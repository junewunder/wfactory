use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt::{self, Display, Formatter};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};

use crate::borrowed::Tree;
use crate::command::{Finished, HeldSignals, Show, finished};
use crate::declared_modules::SourceTree;
use crate::git::{self, Change, Kind};
use crate::readers::{Checkout, Found, ReadsTests, ReportedTests, Runs, RustTests, TOOLS};
use crate::rust_source::{TakenBack, taken_back, test_functions, tests_outside_test_modules};
use crate::table::{self, Table};
use crate::test_files::{
    ChangedTests, TestFiles, changed_tests, has_no_reader, is_a_test_file_in_any_language, is_kept,
};

pub const NEW_TESTS: &str = "new-tests";
const BASE: &str = "base";
const COMMAND: &str = "command";
const TEST_FILES: &str = "test-files";
pub const TESTS: &str = "tests";
pub const EVERY_TEST: &str = "every test";
pub const RUNS_AT_MOST: i32 = 3;

const SOME_FAIL_WITHOUT: u8 = 0;
const NONE_FAILS_WITHOUT: u8 = 1;
const NO_VERDICT: u8 = 75;

const LONG_ABOUT: &str = "Say which of the candidate's new tests fail without its other changes. This costs two runs of the command: one on the checked-out candidate, and one with its changes outside tests taken back to the base. It costs a third run, of the base's own files, when the candidate edited a JavaScript, TypeScript or Python test file the base has and the first run printed results for it. The tree must be clean, and is put back after each run as with-base does.

The run without the change keeps the candidate's files in tests folders, its files named tests.rs, its files that only #[cfg(test)] module declarations lead to from a lib.rs or main.rs, and the #[cfg(test)] modules of source files the base has too. It also keeps the test files of JavaScript, TypeScript and Python, every conftest.py, and every file in __tests__, __snapshots__ and __mocks__ folders, in whatever language. Every other changed file is as at the base.

In Rust, new tests are the functions marked #[test] or #[...::test] that the base lacks, apart from ones moved unchanged. Tests a macro writes are not found. Results are read from lines on the command's standard output such as `test NAME ... ok` or `test NAME ... FAILED`; that output is shown on standard error. A test with no such line in the run without the change reads as one that does not build without the change, so have cargo test go on after a failure with --no-fail-fast. A test in a #[cfg(test)] module of a new source file reads the same way, since that file goes away with the change. A test that is neither in a #[cfg(test)] module nor in a kept file cannot be told, since it is taken back with the change.

In JavaScript, TypeScript and Python, new tests are looked for in the test files the candidate changed: one is new when its full name, with its groups or classes, is in the results for that file with the change and not in those of the base's own files, apart from ones moved unchanged. So tests a loop or a table makes are found by the names they ran under. Test files are those Vitest, Jest and pytest find by default: *.test.* and *.spec.* files, the scripts in __tests__ folders, test_*.py and *_test.py. --test-files names others. The command must print the tool's own report on standard output, and is best given the tool's exit status too, so that it can also serve as a check:
  Vitest: npx vitest run --reporter=json
  Jest: npx jest --json
  pytest: sh -c 'f=$(mktemp); pytest --continue-on-collection-errors --junitxml=\"$f\"; s=$?; cat \"$f\"; rm \"$f\"; exit $s'
Do not give pytest /dev/stdout as that file, since its other output can write over the report. A test whose file the tool could not load without the change reads as one that does not build without it. A changed test file with no results is listed as one that could not be told.

When no new test is shown to fail without the change, every changed file in a language with no reader here, such as Go or Ruby, is listed as one that could not be told. When one is, only those named like a test file are. A file counts as one with no reader unless its extension is one of documents, data, configuration, lock files or images. One with no extension counts only when it begins with #!.

Exits with 0 when at least one new test fails without the change, 1 when none does or none was added, and 75 when it could not tell, also for the reasons with-base gives no answer.";

pub struct NewTests<'a> {
    pub base: &'a str,
    pub test_files: Option<&'a TestFiles>,
    pub command: &'a [OsString],
    pub show: Show,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    pub file: PathBuf,
    pub name: String,
    pub reading: Reading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    FailsWithout,
    PassesEitherWay,
    DoesNotBuildWithout,
    CouldNotTell(Why),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    NoResultWithTheChange,
    DoesNotPassWithTheChange,
    SeveralOfThatName,
    SeveralFilesOfThatName,
    NamesAtTheBaseUnknown,
    NoReaderForItsLanguage,
    TakenBackToo,
    UnclearWithoutTheChange,
}

impl Display for Reading {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let why = match self {
            Reading::FailsWithout => return f.write_str("fails without the change"),
            Reading::PassesEitherWay => return f.write_str("passes either way"),
            Reading::DoesNotBuildWithout => {
                return f.write_str("does not build without the change");
            }
            Reading::CouldNotTell(why) => why,
        };
        write!(
            f,
            "could not tell ({})",
            match why {
                Why::NoResultWithTheChange => "the command printed no result for it",
                Why::DoesNotPassWithTheChange => "it does not pass with the change",
                Why::SeveralOfThatName => "several tests have its name",
                Why::SeveralFilesOfThatName => "its results name a file that could be several here",
                Why::NamesAtTheBaseUnknown =>
                    "the command's results at the base do not say which tests its file had",
                Why::NoReaderForItsLanguage => "tests in its language cannot be read here",
                Why::TakenBackToo =>
                    "it was taken back with the change: put it in a #[cfg(test)] module or a tests folder",
                Why::UnclearWithoutTheChange => "its result without the change is unclear",
            }
        )
    }
}

pub fn verdict(added: &[Added]) -> u8 {
    let any = |wanted: fn(&Reading) -> bool| added.iter().any(|test| wanted(&test.reading));
    if any(|reading| *reading == Reading::FailsWithout) {
        SOME_FAIL_WITHOUT
    } else if any(|reading| matches!(reading, Reading::CouldNotTell(_))) {
        NO_VERDICT
    } else {
        NONE_FAILS_WITHOUT
    }
}

pub fn command() -> Command {
    Command::new(NEW_TESTS)
        .about("Say which of the candidate's new tests fail without its other changes; costs two runs of the command, or three when a test file of JavaScript, TypeScript or Python was edited")
        .long_about(LONG_ABOUT)
        .arg(
            Arg::new(BASE)
                .long(BASE)
                .value_name("REV")
                .required(true)
                .help("The revision the candidate's changes are counted from, such as its merge base with main"),
        )
        .arg(
            Arg::new(TEST_FILES)
                .long(TEST_FILES)
                .value_name("GLOB")
                .action(ArgAction::Append)
                .help("Which files count as tests in JavaScript, TypeScript and Python, from the top of the repository, such as 'e2e/**/*.ts'; repeat it for more. This takes the place of the tools' default patterns. What it matches in any language but Rust is kept in the run without the change"),
        )
        .arg(table::arg())
        .arg(
            Arg::new(COMMAND)
                .value_name("COMMAND")
                .required(true)
                .num_args(1..)
                .last(true)
                .value_parser(value_parser!(OsString))
                .help("The command that runs the tests and its arguments, run in the current directory with no input"),
        )
}

pub fn run(matches: &ArgMatches) -> anyhow::Result<u8> {
    let base = matches
        .get_one::<String>(BASE)
        .context("new-tests needs --base")?;
    let command: Vec<OsString> = matches
        .get_many::<OsString>(COMMAND)
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let test_files = matches
        .get_many::<String>(TEST_FILES)
        .map(|patterns| TestFiles::new(patterns.cloned()))
        .transpose()?;
    let dir = std::env::current_dir().context("cannot read the current directory")?;
    let table = Table::begin(NEW_TESTS, &dir, matches)?;
    let added = new_tests(
        &dir,
        &NewTests {
            base,
            test_files: test_files.as_ref(),
            command: &command,
            show: |output| std::io::stderr().write_all(output),
        },
    )?;
    table.print(&readings_table(&added))?;
    Ok(verdict(&added))
}

pub fn readings_table(added: &[Added]) -> String {
    if added.is_empty() {
        return String::from("the candidate added no tests\n");
    }
    added
        .iter()
        .map(|test| format!("{}: {}: {}\n", test.file.display(), test.name, test.reading))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestsAdded {
    pub base: String,
    pub tests: usize,
    pub read_from_results: Vec<PathBuf>,
    pub with_no_reader: Vec<PathBuf>,
}

pub fn tests_added(
    dir: &Path,
    base: &str,
    tree: &str,
    test_files: Option<&TestFiles>,
) -> anyhow::Result<TestsAdded> {
    let base = git::commit(dir, base)?;
    let changes = Changes::of(dir, git::changes_between(dir, &base, tree)?, test_files)?;
    let to_run = changes.reported.iter().filter(|file| file.may_add_tests());
    Ok(TestsAdded {
        base,
        tests: changes.added.len(),
        read_from_results: to_run.map(|file| file.path.clone()).collect(),
        with_no_reader: changes.no_reader.clone(),
    })
}

pub fn new_tests(dir: &Path, asked: &NewTests<'_>) -> anyhow::Result<Vec<Added>> {
    let base = git::commit(dir, asked.base)?;
    let tree = Tree::clean(dir)?;
    let top = tree.top().to_owned();
    let candidate = tree.candidate().to_owned();
    let span = tracing::info_span!("proof.new_tests", base, candidate);
    let _entered = span.enter();
    let changes = Changes::of(&top, git::changes(&top, &base, &[])?, asked.test_files)?;
    let mut added = Vec::new();
    if changes.has_tests_to_run() {
        added = read_from_runs(dir, &top, &base, tree, &changes, asked)?;
    }
    let is_shown = verdict(&added) == SOME_FAIL_WITHOUT;
    added.extend(
        changes
            .with_no_reader(is_shown)
            .into_iter()
            .map(|file| Added {
                file,
                name: EVERY_TEST.to_owned(),
                reading: Reading::CouldNotTell(Why::NoReaderForItsLanguage),
            }),
    );
    tracing::debug!(name: "proof.new_tests.end", added = added.len(), verdict = verdict(&added), "proof.new_tests.end");
    Ok(added)
}

fn read_from_runs(
    dir: &Path,
    top: &Path,
    base: &str,
    tree: Tree,
    changes: &Changes,
    asked: &NewTests<'_>,
) -> anyhow::Result<Vec<Added>> {
    let checkout = changes.checkout(top, dir)?;
    let readers = changes.readers(&checkout);
    let may_run_the_base = changes.reported.iter().any(ChangedTests::is_edited);
    let borrows = match may_run_the_base {
        true => &changes.paths,
        false => &changes.taken_back,
    };
    let borrowed = tree.borrows(top, base, borrows)?;
    let mut signals = HeldSignals::hold()?;
    let mut run = |prepared: &dyn Fn() -> anyhow::Result<()>| {
        borrowed.put_back_after(Finished::shown, || {
            prepared()?;
            finished(dir, asked.command, &mut signals, asked.show)
        })
    };
    let with = run(&|| Ok(()))?.stdout;
    let asks_for_the_base = readers.iter().any(|reader| reader.asks_for_the_base(&with));
    let at_the_base = match asks_for_the_base {
        true => Some(run(&|| borrowed.write(top, base, &changes.paths))?.stdout),
        false => None,
    };
    let read = |without: Option<&str>| -> Vec<Added> {
        let runs = Runs {
            with: &with,
            base: at_the_base.as_deref(),
            without,
        };
        readers
            .iter()
            .flat_map(|reader| reader.added(&runs))
            .collect()
    };
    let added = read(None);
    let nothing_to_learn = changes.taken_back.is_empty()
        || !added
            .iter()
            .any(|test| test.reading == Reading::PassesEitherWay);
    if nothing_to_learn {
        return Ok(added);
    }
    let without = run(&|| {
        borrowed.write(top, base, &changes.taken_back)?;
        for (path, source) in &changes.keeping_tests {
            std::fs::write(top.join(path), source).with_context(|| {
                format!("cannot take back all but the tests of {}", path.display())
            })?;
        }
        Ok(())
    })?;
    Ok(read(Some(&without.stdout)))
}

pub struct Changes {
    pub added: Vec<Found>,
    reported: Vec<ChangedTests>,
    no_reader: Vec<PathBuf>,
    paths: Vec<OsString>,
    test_files: Option<TestFiles>,
    taken_back: Vec<OsString>,
    keeping_tests: Vec<(PathBuf, String)>,
}

impl Changes {
    pub fn of(
        top: &Path,
        changed: Vec<Change>,
        test_files: Option<&TestFiles>,
    ) -> anyhow::Result<Changes> {
        let mut changes = Changes {
            added: Vec::new(),
            reported: Vec::new(),
            no_reader: Vec::new(),
            paths: Vec::new(),
            test_files: test_files.cloned(),
            taken_back: Vec::new(),
            keeping_tests: Vec::new(),
        };
        let mut gone = Vec::new();
        let mut modules = SourceTree::at(top);
        for change in changed {
            let (before, after) = sources(top, &change)
                .with_context(|| format!("cannot read {}", change.path.display()))?;
            let mut old = test_functions(before.as_deref().unwrap_or_default());
            changes.paths.push(change.path.clone().into_os_string());
            let reported = changed_tests(top, &change, test_files)
                .with_context(|| format!("cannot read {}", change.path.display()))?;
            changes.reported.extend(reported);
            let is_unread = change.kind != Kind::OnlyInBase
                && has_no_reader(top, &change)
                    .with_context(|| format!("cannot read {}", change.path.display()))?;
            if is_unread {
                changes.no_reader.push(change.path.clone());
            }
            let kept_whole = is_test_file(&change.path)
                || (!is_rust(&change.path) && is_kept(&change.path, test_files))
                || (after.is_some() && modules.builds_only_for_tests(&change.path));
            let not_kept = match (&after, kept_whole) {
                (Some(after), false) => tests_outside_test_modules(after),
                _ => Vec::new(),
            };
            for function in test_functions(after.as_deref().unwrap_or_default()) {
                match old.iter().position(|old| old.name == function.name) {
                    Some(at) => {
                        old.swap_remove(at);
                    }
                    None => changes.added.push(Found {
                        file: change.path.clone(),
                        taken_back: not_kept.iter().any(|test| test.name == function.name),
                        function,
                    }),
                }
            }
            gone.append(&mut old);
            if kept_whole {
                continue;
            }
            let source = match (before, after) {
                (Some(before), Some(after)) => taken_back(&before, &after),
                _ => TakenBack::AsAtTheBase,
            };
            match source {
                TakenBack::NothingButTests => continue,
                TakenBack::AsAtTheBase => {}
                TakenBack::WithTheCandidatesTests(source) => {
                    changes.keeping_tests.push((change.path.clone(), source));
                }
            }
            changes.taken_back.push(change.path.into_os_string());
        }
        changes.added.retain(|test| {
            let moved = gone.iter().position(|gone| gone.code == test.function.code);
            if let Some(at) = moved {
                gone.swap_remove(at);
            }
            moved.is_none()
        });
        Ok(changes)
    }

    fn has_tests_to_run(&self) -> bool {
        !self.added.is_empty() || self.reported.iter().any(ChangedTests::may_add_tests)
    }

    fn with_no_reader(&self, one_is_shown_to_fail: bool) -> Vec<PathBuf> {
        self.no_reader
            .iter()
            .filter(|path| {
                !one_is_shown_to_fail
                    || is_a_test_file_in_any_language(path, self.test_files.as_ref())
            })
            .cloned()
            .collect()
    }

    fn checkout(&self, top: &Path, dir: &Path) -> anyhow::Result<Checkout> {
        let mut files = BTreeSet::new();
        if !self.reported.is_empty() {
            let listed = git::bytes(top, &["ls-files", "-z"], &[])?;
            files.extend(git::fields(&listed).map(PathBuf::from));
            files.extend(self.reported.iter().map(|file| file.path.clone()));
        }
        let dir = dir
            .canonicalize()
            .with_context(|| format!("cannot find {}", dir.display()))?;
        Ok(Checkout {
            dir: dir.strip_prefix(top).unwrap_or(Path::new("")).to_owned(),
            top: top.to_owned(),
            files,
        })
    }

    fn readers<'c>(&'c self, checkout: &'c Checkout) -> Vec<Box<dyn ReadsTests + 'c>> {
        let mut readers: Vec<Box<dyn ReadsTests + 'c>> = vec![Box::new(RustTests(&self.added))];
        for (at, tool) in TOOLS.iter().enumerate() {
            let of_the_tool = self.reported.iter().filter(|file| file.is_read_by(at));
            readers.push(Box::new(ReportedTests {
                tool: *tool,
                changed: of_the_tool.collect(),
                checkout,
            }));
        }
        readers
    }
}

fn sources(top: &Path, change: &Change) -> anyhow::Result<(Option<String>, Option<String>)> {
    if !is_rust(&change.path) {
        return Ok((None, None));
    }
    let before = match change.kind {
        Kind::OnlyInCandidate => None,
        Kind::OnlyInBase | Kind::InBoth => change.base.text(top)?,
    };
    let after = match change.kind {
        Kind::OnlyInBase => None,
        Kind::OnlyInCandidate | Kind::InBoth => change.candidate.text(top)?,
    };
    Ok((before, after))
}

pub fn is_rust(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "rs")
}

pub fn is_in_a_tests_folder(path: &Path) -> bool {
    path.parent()
        .is_some_and(|folder| folder.iter().any(|part| part == TESTS))
}

fn is_test_file(path: &Path) -> bool {
    is_in_a_tests_folder(path)
        || (is_rust(path) && path.file_stem().is_some_and(|stem| stem == TESTS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pytest_command_in_the_help_prints_the_report_and_keeps_the_status_of_pytest() {
        let shown = LONG_ABOUT
            .lines()
            .find_map(|line| line.trim().strip_prefix("pytest: "))
            .unwrap();
        for status in [0, 1] {
            let stands_in = format!(
                "pytest() {{ for last; do :; done; echo '<testsuites/>' > \"${{last#--junitxml=}}\"; return {status}; }}\n"
            );
            let script = shown
                .strip_prefix("sh -c '")
                .and_then(|shown| shown.strip_suffix('\''))
                .unwrap();
            let ran = std::process::Command::new("sh")
                .args(["-c", &format!("{stands_in}{script}")])
                .output()
                .unwrap();
            assert_eq!(ran.stdout, b"<testsuites/>\n");
            assert_eq!(ran.status.code(), Some(status));
        }
    }
}
