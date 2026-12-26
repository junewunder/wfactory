use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};
use std::path::{Path, PathBuf};

use anyhow::ensure;
use serde::{Deserialize, Serialize};

use crate::declared_modules::SourceTree;
use crate::git;
use crate::new_tests::Changes;
use crate::result_lines::{Result as Line, Results};

const BUILT_FROM: &str = "     Built from ";
const RUNNING: &str = "     Running ";
const PASSED_BEFORE: &str = "     Passed before, at ";
const DOC_TESTS: &str = "   Doc-tests ";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestRun {
    pub file: String,
    pub name: String,
    pub seen: Seen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Seen {
    Passed,
    PassedOnlyAlone,
    Failed,
    Ignored,
    WithoutAResult,
    ProgramPassedBefore { program: String, at: String },
    NotInTheOutput,
    InNoProgramOfTheOutput,
}

impl Display for Seen {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Seen::Passed => "ran and passed",
            Seen::PassedOnlyAlone => "failed at first, then ran alone and passed",
            Seen::Failed => "ran and failed",
            Seen::Ignored => "ignored",
            Seen::WithoutAResult => "in the output, without a result that can be read",
            Seen::ProgramPassedBefore { program, at } => {
                return write!(
                    f,
                    "not in the output (its test program {program} was not run again, since it passed at {at} and nothing it is built from had changed)"
                );
            }
            Seen::NotInTheOutput => "not in the output",
            Seen::InNoProgramOfTheOutput => {
                "not in the output (no mod declaration leads to its file from a test program named there)"
            }
        })
    }
}

#[derive(Default)]
struct Program<'o> {
    lines: Vec<&'o str>,
    passed_before: Option<&'o str>,
}

type Programs<'o> = BTreeMap<&'o str, Program<'o>>;

pub fn tests_run(
    dir: &Path,
    base: &str,
    commit: &str,
    outputs: &[String],
) -> anyhow::Result<Vec<TestRun>> {
    let changes = Changes::of(dir, git::changes_between(dir, base, commit)?, None)?;
    if changes.added.is_empty() {
        return Ok(Vec::new());
    }
    let mut programs = Programs::new();
    for output in outputs {
        read_programs(output, &mut programs)?;
    }
    let mut sources = SourceTree::at(dir);
    let mut built_with: BTreeMap<PathBuf, Vec<(&str, Vec<String>)>> = BTreeMap::new();
    for program in programs.keys().copied() {
        ensure!(
            dir.join(program).is_file(),
            "the output names a test program built from {program}, which is no file of this tree"
        );
        for reached in sources.reached_from(Path::new(program)) {
            let with = built_with.entry(reached.file).or_default();
            with.push((program, reached.modules));
        }
    }
    let results: BTreeMap<&str, (String, &Program<'_>)> = programs
        .iter()
        .map(|(file, program)| (*file, (program.lines.join("\n"), program)))
        .collect();
    let results: BTreeMap<&str, (Results<'_>, &Program<'_>)> = results
        .iter()
        .map(|(file, (lines, program))| (*file, (Results::read(lines), *program)))
        .collect();
    Ok(changes
        .added
        .into_iter()
        .map(|test| {
            let name = test.function.name;
            let seen = built_with
                .get(&test.file)
                .into_iter()
                .flatten()
                .filter_map(|(file, modules)| {
                    let (results, program) = results.get(file)?;
                    let printed = [modules.as_slice(), std::slice::from_ref(&name)].concat();
                    Some(program.saw(file, results, &printed.join("::")))
                })
                .min_by_key(Seen::weight)
                .unwrap_or(Seen::InNoProgramOfTheOutput);
            TestRun {
                file: test.file.display().to_string(),
                name,
                seen,
            }
        })
        .collect())
}

impl Seen {
    fn weight(&self) -> u8 {
        match self {
            Seen::Failed => 0,
            Seen::PassedOnlyAlone => 1,
            Seen::Passed => 2,
            Seen::WithoutAResult => 3,
            Seen::Ignored => 4,
            Seen::ProgramPassedBefore { .. } => 5,
            Seen::NotInTheOutput => 6,
            Seen::InNoProgramOfTheOutput => 7,
        }
    }
}

impl Program<'_> {
    fn saw(&self, file: &str, results: &Results<'_>, test: &str) -> Seen {
        let lines = results.of(test);
        let forgiven = format!("first run of {test} failed, and alone it passed");
        if lines.contains(&Line::Failed) {
            Seen::Failed
        } else if self.lines.contains(&forgiven.as_str()) {
            Seen::PassedOnlyAlone
        } else if lines.contains(&Line::Unread) {
            Seen::WithoutAResult
        } else if lines.contains(&Line::Ok) {
            Seen::Passed
        } else if lines.contains(&Line::Ignored) {
            Seen::Ignored
        } else if let Some(at) = self.passed_before.filter(|_| self.lines.is_empty()) {
            Seen::ProgramPassedBefore {
                program: file.to_owned(),
                at: at.to_owned(),
            }
        } else {
            Seen::NotInTheOutput
        }
    }
}

fn read_programs<'o>(output: &'o str, programs: &mut Programs<'o>) -> anyhow::Result<()> {
    let built_from: BTreeMap<&str, &str> = output
        .lines()
        .filter_map(|line| line.strip_prefix(BUILT_FROM)?.split_once(": "))
        .map(|(file, title)| (title, file))
        .collect();
    ensure!(
        !built_from.is_empty() || !output.lines().any(|line| line.starts_with(RUNNING)),
        "the output does not say which file each test program is built from"
    );
    for file in built_from.values() {
        programs.entry(file).or_default();
    }
    let mut running = None;
    for line in output.lines() {
        if let Some(file) = line
            .strip_prefix(RUNNING)
            .and_then(|title| built_from.get(title))
        {
            running = Some(*file);
        } else if line.starts_with(DOC_TESTS) {
            running = None;
        } else if let Some((at, file)) = line
            .strip_prefix(PASSED_BEFORE)
            .and_then(|said| said.split_once(": "))
            .and_then(|(at, title)| Some((at, built_from.get(title)?)))
        {
            programs.entry(file).or_default().passed_before = Some(at);
        } else if let Some(file) = running {
            programs.entry(file).or_default().lines.push(line);
        }
    }
    Ok(())
}
