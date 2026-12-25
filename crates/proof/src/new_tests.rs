use std::ffi::OsString;
use std::fmt::{self, Display, Formatter};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Arg, ArgMatches, Command, value_parser};

use crate::borrowed::Tree;
use crate::command::{Finished, HeldSignals, Show, finished};
use crate::declared_modules::SourceTree;
use crate::git::{self, Change, Kind};
use crate::result_lines::{Result as Line, Results};
use crate::rust_source::{
    TakenBack, TestFunction, taken_back, test_functions, tests_outside_test_modules,
};
use crate::table::{self, Table};

pub const NEW_TESTS: &str = "new-tests";
const BASE: &str = "base";
const COMMAND: &str = "command";
const TESTS: &str = "tests";
const SOURCES: &str = "src";

const SOME_FAIL_WITHOUT: u8 = 0;
const NONE_FAILS_WITHOUT: u8 = 1;
const NO_VERDICT: u8 = 75;

pub struct NewTests<'a> {
    pub base: &'a str,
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
        .about("Say which of the candidate's new tests fail without its other changes; costs two runs of the command")
        .long_about("Say which of the candidate's new tests fail without its other changes. This costs two runs of the command: one on the checked-out candidate, and one with its changes outside tests taken back to the base. The tree must be clean, and is put back after each run as with-base does.\n\nThe second run keeps the candidate's files in tests folders, its files named tests.rs, its files that only #[cfg(test)] module declarations lead to from a lib.rs or main.rs, and the #[cfg(test)] modules of source files the base has too. Every other changed file is as at the base.\n\nNew tests are the functions marked #[test] or #[...::test] that the base lacks, apart from ones moved unchanged. Tests a macro writes are not found. Results are read from lines on the command's standard output such as `test NAME ... ok` or `test NAME ... FAILED`; that output is shown on standard error. A test with no such line in the second run reads as one that does not build without the change, so have cargo test go on after a failure with --no-fail-fast. A test in a #[cfg(test)] module of a new source file reads the same way, since that file goes away with the change. A test that is neither in a #[cfg(test)] module nor in a kept file cannot be told, since it is taken back with the change.\n\nExits with 0 when at least one new test fails without the change, 1 when none does or none was added, and 75 when it could not tell, also for the reasons with-base gives no answer.")
        .arg(
            Arg::new(BASE)
                .long(BASE)
                .value_name("REV")
                .required(true)
                .help("The revision the candidate's changes are counted from, such as its merge base with main"),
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
    let dir = std::env::current_dir().context("cannot read the current directory")?;
    let table = Table::begin(NEW_TESTS, &dir, matches)?;
    let added = new_tests(
        &dir,
        &NewTests {
            base,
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
}

pub fn tests_added(dir: &Path, base: &str, tree: &str) -> anyhow::Result<TestsAdded> {
    let base = git::commit(dir, base)?;
    let changes = Changes::of(dir, git::changes_between(dir, &base, tree)?)?;
    Ok(TestsAdded {
        base,
        tests: changes.added.len(),
    })
}

pub fn new_tests(dir: &Path, asked: &NewTests<'_>) -> anyhow::Result<Vec<Added>> {
    let base = git::commit(dir, asked.base)?;
    let tree = Tree::clean(dir)?;
    let top = tree.top().to_owned();
    let candidate = tree.candidate().to_owned();
    let span = tracing::info_span!("proof.new_tests", base, candidate);
    let _entered = span.enter();
    let changes = Changes::of(&top, git::changes(&top, &base, &[])?)?;
    if changes.added.is_empty() {
        tracing::debug!(name: "proof.new_tests.end", added = 0, "proof.new_tests.end");
        return Ok(Vec::new());
    }

    let borrowed = tree.borrows(&top, &base, &changes.taken_back)?;
    let mut signals = HeldSignals::hold()?;
    let with = borrowed.put_back_after(Finished::shown, || {
        finished(dir, asked.command, &mut signals, asked.show)
    })?;
    let with = Results::read(&with.stdout);
    let passed: Vec<Result<Passed<'_>, Why>> = changes
        .added
        .iter()
        .map(|test| {
            let passed = test.passed_in(&with)?;
            match test.taken_back {
                true => Err(Why::TakenBackToo),
                false => Ok(passed),
            }
        })
        .collect();

    let nothing_to_learn = changes.taken_back.is_empty() || passed.iter().all(Result::is_err);
    let without = match nothing_to_learn {
        true => None,
        false => Some(borrowed.put_back_after(Finished::shown, || {
            borrowed.write(&top, &base, &changes.taken_back)?;
            for (path, source) in &changes.keeping_tests {
                std::fs::write(top.join(path), source).with_context(|| {
                    format!("cannot take back all but the tests of {}", path.display())
                })?;
            }
            finished(dir, asked.command, &mut signals, asked.show)
        })?),
    };
    let without = without.as_ref().map(|ran| Results::read(&ran.stdout));

    let added: Vec<Added> = changes
        .added
        .into_iter()
        .zip(passed)
        .map(|(test, passed)| Added {
            file: test.file,
            name: test.function.name,
            reading: match (passed, &without) {
                (Err(why), _) => Reading::CouldNotTell(why),
                (Ok(_), None) => Reading::PassesEitherWay,
                (Ok(passed), Some(without)) => passed.reads(without),
            },
        })
        .collect();
    tracing::debug!(name: "proof.new_tests.end", added = added.len(), verdict = verdict(&added), "proof.new_tests.end");
    Ok(added)
}

pub struct Changes {
    pub added: Vec<Found>,
    taken_back: Vec<OsString>,
    keeping_tests: Vec<(PathBuf, String)>,
}

pub struct Found {
    pub file: PathBuf,
    pub function: TestFunction,
    taken_back: bool,
}

impl Changes {
    pub fn of(top: &Path, changed: Vec<Change>) -> anyhow::Result<Changes> {
        let mut changes = Changes {
            added: Vec::new(),
            taken_back: Vec::new(),
            keeping_tests: Vec::new(),
        };
        let mut gone = Vec::new();
        let mut modules = SourceTree::at(top);
        for change in changed {
            let (before, after) = sources(top, &change)
                .with_context(|| format!("cannot read {}", change.path.display()))?;
            let mut old = test_functions(before.as_deref().unwrap_or_default());
            let kept_whole = is_test_file(&change.path)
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

enum Printed {
    As(String),
    EndingIn(String),
}

struct Passed<'a> {
    name: &'a str,
    times: usize,
}

impl Found {
    fn printed(&self) -> Printed {
        let shown = self.file.with_extension("");
        let mut parts: Vec<String> = shown
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        let named = |modules: &[String]| {
            let mut path = modules.to_vec();
            path.push(self.function.name.clone());
            path.join("::")
        };
        let last_of =
            |parts: &[String], folder: &str| parts.iter().rposition(|part| part == folder);
        if let Some(at) = last_of(&parts, SOURCES) {
            let mut modules = parts.split_off(at + 1);
            if modules.first().is_some_and(|first| first == "bin") {
                modules.drain(..modules.len().min(2));
            }
            let is_a_root = modules.len() == 1 && matches!(modules[0].as_str(), "lib" | "main");
            let is_a_folders = modules.last().is_some_and(|last| last == "mod");
            if is_a_root || is_a_folders {
                modules.pop();
            }
            return Printed::As(named(&modules));
        }
        if let Some(at) = last_of(&parts, TESTS) {
            let mut modules = parts.split_off(at + 1);
            if modules.len() == 1 || (modules.len() == 2 && modules[1] == "main") {
                return Printed::As(named(&[]));
            }
            if modules.last().is_some_and(|last| last == "mod") {
                modules.pop();
            }
            return Printed::EndingIn(named(&modules[modules.len().saturating_sub(1)..]));
        }
        Printed::EndingIn(named(&[]))
    }

    fn passed_in<'a>(&self, with: &Results<'a>) -> Result<Passed<'a>, Why> {
        let printed = self.printed();
        let mut names = with.names().filter(|name| match &printed {
            Printed::As(whole) => name == whole,
            Printed::EndingIn(end) => name
                .strip_suffix(end.as_str())
                .is_some_and(|before| before.is_empty() || before.ends_with("::")),
        });
        let name = names.next().ok_or(Why::NoResultWithTheChange)?;
        if names.next().is_some() {
            return Err(Why::SeveralOfThatName);
        }
        let results = with.of(name);
        if results.iter().any(|result| *result != Line::Ok) {
            return Err(Why::DoesNotPassWithTheChange);
        }
        Ok(Passed {
            name,
            times: results.len(),
        })
    }
}

impl Passed<'_> {
    fn reads(&self, without: &Results<'_>) -> Reading {
        let results = without.of(self.name);
        let all = |wanted: Line| results.iter().all(|result| *result == wanted);
        if results.is_empty() {
            Reading::DoesNotBuildWithout
        } else if results.len() < self.times {
            Reading::CouldNotTell(Why::SeveralOfThatName)
        } else if all(Line::Failed) {
            Reading::FailsWithout
        } else if all(Line::Ok) {
            Reading::PassesEitherWay
        } else if self.times > 1 {
            Reading::CouldNotTell(Why::SeveralOfThatName)
        } else {
            Reading::CouldNotTell(Why::UnclearWithoutTheChange)
        }
    }
}
