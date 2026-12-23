use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::Write;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Arg, ArgMatches, Command, value_parser};

use crate::borrowed::Tree;
use crate::command::{HeldSignals, output_of};
use crate::git;
use crate::old_tests::{
    OldTest, OldTests, is_replaced_by_an_inline_module, is_test_file, name_in_its_crate,
    test_target,
};
use crate::results::{Outcome, Results};
use crate::rust_tests::RustTests;
use crate::table::{self, Table};

pub const BASE_TESTS: &str = "base-tests";
const BASE: &str = "base";
const COMMAND: &str = "command";
const ALL_STILL_PASS: u8 = 0;
const ONE_DOES_NOT: u8 = 1;
const COULD_NOT_TELL: u8 = 75;
const NO_VERDICT_ON_THE_WORK: &str = "A test that fails or does not build here is no verdict on the work: its behaviour may be meant to change.";

pub struct BaseTests<'a> {
    pub base: &'a str,
    pub command: &'a [OsString],
}

pub struct Report {
    base: String,
    candidate: String,
    tests: Vec<Judged>,
    changed_around_tests: BTreeSet<PathBuf>,
    ran: Option<String>,
    output: Vec<u8>,
}

struct Judged {
    name: String,
    file: PathBuf,
    verdict: Verdict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    StillPasses,
    Fails,
    DoesNotBuild,
    CouldNotTell(String),
}

struct Placed {
    name: String,
    files_with_its_name: usize,
    lines: RangeInclusive<usize>,
    lines_of_all: Vec<RangeInclusive<usize>>,
    old_from: usize,
}

pub fn command() -> Command {
    Command::new(BASE_TESTS)
        .about("Run the tests the candidate changed or removed as they were at the base, on the candidate's source")
        .long_about("Run the Rust tests the checked-out candidate changed or removed as they were at the base, on the candidate's source, then put the tree and index back.\n\nChanged or removed test files (tests.rs, and everything under a tests directory) and the test modules that end changed source files are written as they were at the base. Test files the candidate added to a package's tests directory do not exist while the command runs. The base is taken as given: name the commit the candidate started from, or changes made since on its branch count as the candidate's.\n\nFor each test whose text the candidate changed or removed, it prints one of: still passes, fails on the candidate, does not build on the candidate, could not tell. It reads the command's output for lines such as `test NAME ... ok` and for where the compiler's errors point. That output is passed on to stderr once the command has ended. A change to what tests share, such as a helper or a snapshot, is named but not judged. Tests written inside an item macro such as proptest! cannot be named: when that macro's text changed, it says could not tell. It knows such a macro by a test attribute in it, or in the macro_rules! of the same file that it calls.\n\nThe tree must be clean, and whatever the command changes is undone, except in files git ignores.\n\nExits with 0 when every such test still passes or the candidate changed none, in which case the command is not run; with 1 when one fails or does not build; with 75 when it could not tell or could not run. A failure is no verdict on the work, since behaviour may be meant to change.")
        .arg(
            Arg::new(BASE)
                .long(BASE)
                .value_name("REV")
                .required(true)
                .help("The revision to take the tests from"),
        )
        .arg(table::arg())
        .arg(
            Arg::new(COMMAND)
                .value_name("COMMAND")
                .required(true)
                .num_args(1..)
                .last(true)
                .value_parser(value_parser!(OsString))
                .help("The command that runs the tests and its arguments, run in the current directory with no input, such as cargo test --workspace --no-fail-fast"),
        )
}

pub fn run(matches: &ArgMatches) -> anyhow::Result<u8> {
    let base = matches
        .get_one::<String>(BASE)
        .context("base-tests needs --base")?;
    let command: Vec<OsString> = matches
        .get_many::<OsString>(COMMAND)
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let dir = std::env::current_dir().context("cannot read the current directory")?;
    let table = Table::begin(BASE_TESTS, &dir, matches)?;
    let report = base_tests(
        &dir,
        &BaseTests {
            base,
            command: &command,
        },
    )?;
    std::io::stderr()
        .write_all(&report.output)
        .context("cannot show the command's output")?;
    table.print(&report.to_text())?;
    Ok(report.exit_code())
}

pub fn base_tests(dir: &Path, asked: &BaseTests<'_>) -> anyhow::Result<Report> {
    let base = git::commit(dir, asked.base)?;
    let tree = Tree::clean(dir)?;
    let (top, candidate) = (tree.top().to_owned(), tree.candidate().to_owned());
    let span = tracing::info_span!("proof.base_tests", base, candidate);
    let _entered = span.enter();
    let old = OldTests::between(&top, &base)?;
    let mut report = Report {
        base,
        candidate,
        tests: Vec::new(),
        changed_around_tests: old.changed_around_tests,
        ran: None,
        output: Vec::new(),
    };
    if old.changed.iter().all(|test| test.not_judged.is_some()) {
        report.tests = old
            .changed
            .iter()
            .map(|test| Judged::unplaced(&top, test))
            .collect();
        report.log();
        return Ok(report);
    }
    let borrowed = tree.borrows(&top, &report.base, &old.paths)?;
    let mut signals = HeldSignals::hold()?;
    let (tests, ran, output) = borrowed.put_back_after(
        |(_, status, _)| format!("the command ended with {status}"),
        || {
            borrowed.write(&top, &report.base, &old.paths)?;
            for (path, text) in &old.rewritten {
                std::fs::write(top.join(path), text)
                    .with_context(|| format!("cannot write {}", path.display()))?;
            }
            let placed = old
                .changed
                .iter()
                .map(|test| Placed::find(&top, test))
                .collect::<anyhow::Result<Vec<_>>>()?;
            let (status, output) = output_of(dir, asked.command, &mut signals)?;
            let mut results = Results::read(&String::from_utf8_lossy(&output));
            results.errors = results
                .errors
                .iter()
                .filter_map(|(path, line)| Some((in_the_tree(&top, dir, path)?, *line)))
                .collect();
            let tests = old
                .changed
                .iter()
                .zip(placed)
                .map(|(test, placed)| match placed {
                    Some(placed) => Judged {
                        verdict: placed.verdict(&top, test, &old.paths, &results),
                        name: placed.name,
                        file: test.file.clone(),
                    },
                    None => Judged::unplaced(&top, test),
                })
                .collect();
            Ok((tests, status.to_string(), output))
        },
    )?;
    report.tests = tests;
    report.ran = Some(ran);
    report.output = output;
    report.log();
    Ok(report)
}

fn in_the_tree(top: &Path, dir: &Path, path: &Path) -> Option<PathBuf> {
    let dir = dir.canonicalize().ok()?;
    let mut from: Vec<&Path> = dir
        .ancestors()
        .take_while(|ancestor| ancestor.starts_with(top))
        .collect();
    from.reverse();
    from.iter()
        .map(|ancestor| ancestor.join(path))
        .find(|full| full.is_file())?
        .canonicalize()
        .ok()?
        .strip_prefix(top)
        .ok()
        .map(Path::to_owned)
}

impl Placed {
    fn find(top: &Path, test: &OldTest) -> anyhow::Result<Option<Placed>> {
        if test.not_judged.is_some() {
            return Ok(None);
        }
        let shown = || format!("cannot find {} in {}", test.name, test.file.display());
        let text = std::fs::read_to_string(top.join(&test.file)).with_context(shown)?;
        let read = RustTests::read(&text).with_context(shown)?;
        let here = read
            .tests
            .iter()
            .find(|found| found.name == test.name)
            .with_context(shown)?;
        let name = name_in_its_crate(top, &test.file, &test.name);
        Ok(Some(Placed {
            files_with_its_name: files_with(top, &name)?,
            name,
            lines: read.lines_of(here),
            lines_of_all: read.tests.iter().map(|one| read.lines_of(one)).collect(),
            old_from: match read.trailing_module {
                Some(start) if !is_test_file(&test.file) => read.line_at(start),
                _ => 1,
            },
        }))
    }

    fn verdict(
        &self,
        top: &Path,
        test: &OldTest,
        put_back: &[OsString],
        results: &Results,
    ) -> Verdict {
        let outcomes = results.of(&self.name, test.by_case);
        let count = |wanted| {
            outcomes
                .iter()
                .filter(|outcome| **outcome == wanted)
                .count()
        };
        let (passed, failed) = (count(Outcome::Passed), count(Outcome::Failed));
        let files = self.files_with_its_name;
        if passed + failed > 0 && files > 1 && (passed + failed < files || passed * failed > 0) {
            return Verdict::CouldNotTell(format!(
                "tests in {files} files have this name, and the {} results printed do not say which is this one's",
                passed + failed
            ));
        }
        match (passed, failed) {
            (0, 0) => self.verdict_without_a_result(top, test, put_back, results, &outcomes),
            (_, 0) => Verdict::StillPasses,
            (0, _) => Verdict::Fails,
            _ if test.by_case => Verdict::Fails,
            _ => Verdict::CouldNotTell(String::from("it both passed and failed")),
        }
    }

    fn verdict_without_a_result(
        &self,
        top: &Path,
        test: &OldTest,
        put_back: &[OsString],
        results: &Results,
        outcomes: &[Outcome],
    ) -> Verdict {
        if outcomes.contains(&Outcome::Ignored) {
            return Verdict::CouldNotTell(String::from("it is ignored, so it did not run"));
        }
        let breaks_it = |(path, line): &(PathBuf, usize)| {
            *path == test.file
                && *line >= self.old_from
                && (self.lines.contains(line)
                    || !self.lines_of_all.iter().any(|lines| lines.contains(line)))
        };
        let breaks_what_it_shares = || {
            test_target(top, &test.file).is_some_and(|(tests, target)| {
                results.could_not_build_test_target(&target)
                    && results.errors.iter().any(|(path, _)| {
                        path.starts_with(&tests)
                            && test_target(top, path).is_none()
                            && put_back.iter().any(|old| path == Path::new(old))
                    })
            })
        };
        if results.errors.iter().any(breaks_it) || breaks_what_it_shares() {
            return Verdict::DoesNotBuild;
        }
        Verdict::CouldNotTell(match results.errors.first() {
            Some((path, line)) => format!(
                "the command printed no result for it, and the compiler stopped at {}:{line}",
                path.display()
            ),
            None => String::from("the command printed no result for it"),
        })
    }
}

fn files_with(top: &Path, name: &str) -> anyhow::Result<usize> {
    let function = format!("fn {}", name.rsplit("::").next().unwrap_or(name));
    let listed = git::bytes(top, &["ls-files", "-z"], &[])?;
    let holds_it = |file: &Path| {
        let Ok(text) = std::fs::read_to_string(top.join(file)) else {
            return false;
        };
        text.contains(&function)
            && RustTests::read(&text).is_ok_and(|read| {
                read.tests
                    .iter()
                    .any(|test| name_in_its_crate(top, file, &test.name) == name)
            })
            && !is_replaced_by_an_inline_module(top, file)
    };
    Ok(git::fields(&listed)
        .map(Path::new)
        .filter(|file| file.extension().is_some_and(|extension| extension == "rs"))
        .filter(|file| holds_it(file))
        .count())
}

impl Judged {
    fn unplaced(top: &Path, test: &OldTest) -> Judged {
        Judged {
            name: name_in_its_crate(top, &test.file, &test.name),
            file: test.file.clone(),
            verdict: Verdict::CouldNotTell(test.not_judged.clone().unwrap_or_default()),
        }
    }
}

impl Report {
    pub fn exit_code(&self) -> u8 {
        let any =
            |wanted: fn(&Verdict) -> bool| self.tests.iter().any(|test| wanted(&test.verdict));
        if any(|verdict| matches!(verdict, Verdict::Fails | Verdict::DoesNotBuild)) {
            ONE_DOES_NOT
        } else if any(|verdict| matches!(verdict, Verdict::CouldNotTell(_))) {
            COULD_NOT_TELL
        } else {
            ALL_STILL_PASS
        }
    }

    pub fn to_text(&self) -> String {
        let mut lines = Vec::new();
        if self.tests.is_empty() {
            lines.push(format!(
                "The candidate {} changed or removed no test's own text since {}, so the command was not run.",
                self.candidate, self.base
            ));
        } else {
            lines.push(format!(
                "Tests the candidate {} changed or removed, as they were at {}, on the candidate's source:",
                self.candidate, self.base
            ));
            lines.extend(self.tests.iter().map(|test| {
                let shown = format!("{} ({})", test.name, test.file.display());
                match &test.verdict {
                    Verdict::StillPasses => format!("- still passes: {shown}"),
                    Verdict::Fails => format!("- fails on the candidate: {shown}"),
                    Verdict::DoesNotBuild => format!("- does not build on the candidate: {shown}"),
                    Verdict::CouldNotTell(why) => format!("- could not tell: {shown}: {why}"),
                }
            }));
            lines.push(match &self.ran {
                Some(status) => format!("The command ended with {status}."),
                None => String::from("None of them could be judged, so the command was not run."),
            });
            lines.push(NO_VERDICT_ON_THE_WORK.to_owned());
        }
        if !self.changed_around_tests.is_empty() {
            lines.push(String::from(
                "Changed test code where no old test's own text changed, such as a helper, a snapshot or an added test, is not judged:",
            ));
            lines.extend(
                self.changed_around_tests
                    .iter()
                    .map(|path| format!("- {}", path.display())),
            );
        }
        lines.join("\n") + "\n"
    }

    fn log(&self) {
        tracing::debug!(name: "proof.base_tests.end", tests = self.tests.len(), exit_code = self.exit_code(), ran = self.ran, "proof.base_tests.end");
    }
}
