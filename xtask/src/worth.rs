use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail, ensure};
use clap::Parser;
use serde::{Deserialize, Serialize};

use crate::test_run::build::{self, Executable};
use crate::test_run::pool;

const KEPT_IN: &str = "target/worth";
const INSTALL: &str = "install it with cargo install --locked cargo-mutants";
const LEAVE_OUT_IGNORED: &str = "--gitignore=true";
const ALL_CAUGHT: i32 = 0;
const SOME_MISSED: i32 = 2;
const SOME_TIMED_OUT: i32 = 3;
const FEW: usize = 2;
const RUN_THEN_PRINT_TIMES: &str = r#""$@" >/dev/null 2>&1 || exit; times"#;

const METHOD: &str = "\
How to trim a test file:
  1. Measure it, with the source files it is about as --breaks.
  2. Keep each test that alone catches a break.
  3. Merge tests that build the same world.
  4. Move what a plain function can show into a unit test.
  5. Remove a test when a cheaper one catches all it catches.
  6. Run --again with the result file of step 1. Add --test NAME and --lib to say where the tests are now, if some moved.
  7. Put the numbers before and after in the commit message.

A test that catches no break is a candidate to go, not a verdict. The breaks are small edits of one line. Look a second time before removing a test of a crash at a bad moment, of a lost or doubled landing, or of two holders of one unit.

The breaks are made in a copy under target/worth, never in the work tree. The copy leaves out what git ignores. A run that is killed leaves its copy there. CARGO_MUTANTS_JOBS=2 makes two at a time, each with a build of its own, so it needs twice the memory.";

#[derive(Debug, Parser)]
#[command(
    bin_name = "cargo xtask worth",
    about = "Measure which tests of one file are necessary: break the code many times with cargo-mutants and see which tests notice",
    after_help = METHOD
)]
struct Asked {
    #[arg(
        short,
        long,
        required_unless_present = "again",
        conflicts_with = "again",
        help = "The package whose tests are measured"
    )]
    package: Option<String>,
    #[arg(
        long,
        value_name = "NAME",
        required_unless_present_any = ["lib", "again"],
        help = "The test file to measure, or with --again, a file to run in place of the measured one"
    )]
    test: Vec<String>,
    #[arg(
        long,
        help = "Measure the package's unit tests, or with --again, run them in place of the measured file"
    )]
    lib: bool,
    #[arg(
        long,
        value_name = "FILE",
        required_unless_present = "again",
        conflicts_with = "again",
        help = "A source file to break, from the root of the workspace. May be repeated"
    )]
    breaks: Vec<String>,
    #[arg(
        long,
        value_name = "COUNT",
        default_value_t = 60,
        conflicts_with = "again",
        value_parser = clap::value_parser!(u32).range(1..),
        help = "Make at most this many breaks, spread evenly over the files"
    )]
    most: u32,
    #[arg(
        long,
        value_name = "RESULT",
        help = "Make only the breaks this result says were caught, and fail if a test no longer catches one"
    )]
    again: Option<PathBuf>,
}

impl Asked {
    fn targets(&self) -> Vec<String> {
        let files = self.test.iter().map(|name| format!("--test={name}"));
        files
            .chain(self.lib.then(|| String::from("--lib")))
            .collect()
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Worth {
    package: String,
    target: String,
    possible: usize,
    tests: Vec<Test>,
    breaks: Vec<Break>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Test {
    name: String,
    cpu_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Break {
    #[serde(flatten)]
    made: Made,
    ended: Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Made {
    name: String,
    file: String,
    line: usize,
    edit: String,
    nth_of_this_edit: usize,
}

impl Made {
    fn is_the_same_edit(&self, other: &Made) -> bool {
        (&self.file, &self.edit, self.nth_of_this_edit)
            == (&other.file, &other.edit, other.nth_of_this_edit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Ended {
    CaughtBy(BTreeSet<String>),
    CaughtByNone,
    DidNotBuild,
    TimedOut,
    NamedNoFailedTest,
}

#[derive(Debug, Deserialize)]
struct Mutant {
    name: String,
    file: String,
    span: Span,
}

#[derive(Debug, Deserialize)]
struct Span {
    start: Position,
}

#[derive(Debug, Deserialize)]
struct Position {
    line: usize,
    column: usize,
}

#[derive(Debug, Deserialize)]
struct Outcomes {
    outcomes: Vec<Outcome>,
}

#[derive(Debug, Deserialize)]
struct Outcome {
    scenario: Scenario,
    summary: Summary,
    log_path: PathBuf,
}

#[derive(Debug, Deserialize)]
enum Scenario {
    Baseline,
    Mutant(Mutant),
}

#[derive(Debug, Deserialize)]
enum Summary {
    Success,
    CaughtMutant,
    MissedMutant,
    Unviable,
    Failure,
    Timeout,
}

pub fn run(root: &Path) -> anyhow::Result<()> {
    let asked = Asked::parse_from(std::env::args_os().skip(1));
    match &asked.again {
        Some(result) => again(root, result, asked.targets()),
        None => measure(root, &asked),
    }
}

fn measure(root: &Path, asked: &Asked) -> anyhow::Result<()> {
    let package = asked.package.clone().context("--package names a package")?;
    let [target] = <[String; 1]>::try_from(asked.targets()).map_err(|_| {
        anyhow::anyhow!("measure one test file at a time: give one --test or --lib")
    })?;
    let listed = possible(root, &asked.breaks)?;
    let chosen = spread(&listed, usize::try_from(asked.most)?);
    let tests = costs(root, &package, &target)?;
    let breaks = make(root, &package, std::slice::from_ref(&target), &chosen)?;
    let worth = Worth {
        package,
        target,
        possible: listed.len(),
        tests,
        breaks,
    };
    let kept = keep(root, &worth)?;
    print!("{}", report(&worth)?);
    println!(
        "\nKept in {kept}. After trimming: cargo xtask worth --again {kept}",
        kept = kept.strip_prefix(root).unwrap_or(&kept).display()
    );
    Ok(())
}

fn again(root: &Path, result: &Path, targets: Vec<String>) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(result)
        .with_context(|| format!("cannot read {}", result.display()))?;
    let before: Worth = serde_json::from_str(&text)
        .with_context(|| format!("{} is no result of this verb", result.display()))?;
    let targets = if targets.is_empty() {
        vec![before.target.clone()]
    } else {
        targets
    };
    let files: BTreeSet<String> = before.caught().map(|(made, _)| made.file.clone()).collect();
    ensure!(
        !files.is_empty(),
        "{} holds no caught break, so there is nothing to make again",
        result.display()
    );
    let listed = possible(root, &Vec::from_iter(files))?;
    let chosen: Vec<&Made> = listed
        .iter()
        .filter(|made| before.caught().any(|(was, _)| was.is_the_same_edit(made)))
        .collect();
    let now = if chosen.is_empty() {
        Vec::new()
    } else {
        make(root, &before.package, &targets, &chosen)?
    };
    println!("{}", still_caught(&before, &now)?);
    Ok(())
}

fn mutants(root: &Path) -> Command {
    let mut command = Command::new("cargo-mutants");
    command
        .args(["mutants", "--no-config", LEAVE_OUT_IGNORED])
        .current_dir(root)
        .stdin(Stdio::null());
    command
}

fn possible(root: &Path, files: &[String]) -> anyhow::Result<Vec<Made>> {
    for file in files {
        ensure!(
            root.join(file).is_file(),
            "there is no {file}: name each source file to break by its path from the root of the workspace"
        );
    }
    let mut command = mutants(root);
    command
        .args(["--list", "--json"])
        .args(files.iter().map(|file| format!("--file={file}")))
        .stdout(Stdio::piped());
    let output = crate::start(&mut command, INSTALL)?.wait_with_output()?;
    ensure!(
        output.status.success(),
        "cargo mutants could not list the breaks"
    );
    let listed: Vec<Mutant> = serde_json::from_slice(&output.stdout)
        .context("cargo mutants lists breaks in a form this verb does not know")?;
    ensure!(
        !listed.is_empty(),
        "cargo mutants finds nothing to break in {}",
        files.join(", ")
    );
    Ok(numbered(listed))
}

fn numbered(listed: Vec<Mutant>) -> Vec<Made> {
    let mut seen = BTreeMap::new();
    listed
        .into_iter()
        .map(|Mutant { name, file, span }| {
            let at = format!("{file}:{}:{}: ", span.start.line, span.start.column);
            let edit = name.strip_prefix(&at).unwrap_or(&name).to_owned();
            let nth: &mut usize = seen.entry((file.clone(), edit.clone())).or_default();
            *nth += 1;
            Made {
                name,
                file,
                line: span.start.line,
                edit,
                nth_of_this_edit: *nth,
            }
        })
        .collect()
}

fn spread(listed: &[Made], most: usize) -> Vec<&Made> {
    let count = most.min(listed.len());
    (0..count)
        .map(|at| &listed[at * listed.len() / count])
        .collect()
}

fn make(
    root: &Path,
    package: &str,
    targets: &[String],
    chosen: &[&Made],
) -> anyhow::Result<Vec<Break>> {
    let kept_in = root.join(KEPT_IN);
    std::fs::create_dir_all(&kept_in)?;
    let scratch = tempfile::tempdir_in(&kept_in)?;
    let usual = toml::Value::try_from(std::env::temp_dir())?;
    let mut lines: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    for made in chosen {
        lines.entry(&made.file).or_default().insert(made.line);
    }
    let mut diff = String::new();
    for (file, lines) in &lines {
        let source = std::fs::read_to_string(root.join(file))?;
        diff.push_str(&diff_that_adds(file, &source, lines)?);
    }
    let only_these_lines = scratch.path().join("chosen.diff");
    std::fs::write(&only_these_lines, diff)?;
    let mut command = mutants(root);
    command
        .env("TMPDIR", scratch.path())
        .arg("--output")
        .arg(scratch.path())
        .arg(format!("--test-package={package}"))
        .arg("--in-diff")
        .arg(&only_these_lines)
        .args(lines.keys().map(|file| format!("--file={file}")))
        .args(
            chosen
                .iter()
                .map(|made| format!("--re=^{}$", regex::escape(&made.name))),
        )
        .args(targets.iter().map(|target| format!("--cargo-arg={target}")))
        .arg("--cargo-arg=--no-fail-fast")
        .arg(format!("--cargo-arg=--config=env.TMPDIR.value={usual}"))
        .arg("--cargo-arg=--config=env.TMPDIR.force=true");
    let status = crate::start(&mut command, INSTALL)?.wait()?;
    if !matches!(
        status.code(),
        Some(ALL_CAUGHT | SOME_MISSED | SOME_TIMED_OUT)
    ) {
        bail!(
            "cargo mutants gave no result ({status}): the tests must build and pass on unbroken code, in a copy that is no git checkout"
        );
    }
    read(&scratch.path().join("mutants.out"), chosen)
}

fn diff_that_adds(file: &str, source: &str, lines: &BTreeSet<usize>) -> anyhow::Result<String> {
    let mut diff = format!("--- a/{file}\n+++ b/{file}\n");
    for (added_before, line) in lines.iter().enumerate() {
        let text = source
            .lines()
            .nth(line - 1)
            .with_context(|| format!("{file} has no line {line}"))?;
        let follows = line - 1 - added_before;
        writeln!(diff, "@@ -{follows},0 +{line},1 @@\n+{text}")?;
    }
    Ok(diff)
}

fn read(directory: &Path, chosen: &[&Made]) -> anyhow::Result<Vec<Break>> {
    let path = directory.join("outcomes.json");
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let Outcomes { outcomes } = serde_json::from_str(&text)
        .context("cargo mutants writes outcomes in a form this verb does not know")?;
    let mut breaks = Vec::new();
    for outcome in outcomes {
        let Scenario::Mutant(mutant) = outcome.scenario else {
            continue;
        };
        let Some(made) = chosen.iter().find(|made| made.name == mutant.name) else {
            continue;
        };
        let ended = match outcome.summary {
            Summary::CaughtMutant => {
                let log = directory.join(outcome.log_path);
                let log = std::fs::read(&log)
                    .with_context(|| format!("cannot read {}", log.display()))?;
                caught_by(&String::from_utf8_lossy(&log))
            }
            Summary::MissedMutant => Ended::CaughtByNone,
            Summary::Unviable => Ended::DidNotBuild,
            Summary::Timeout => Ended::TimedOut,
            Summary::Success | Summary::Failure => {
                bail!("cargo mutants did not say how {} ended", mutant.name)
            }
        };
        breaks.push(Break {
            made: (*made).clone(),
            ended,
        });
    }
    ensure!(
        breaks.len() == chosen.len(),
        "cargo mutants ended {} of the {} breaks asked for",
        breaks.len(),
        chosen.len()
    );
    Ok(breaks)
}

fn caught_by(log: &str) -> Ended {
    let mut names = BTreeSet::new();
    let mut read_to = 0;
    for line in log.split_inclusive('\n') {
        read_to += line.len();
        if line.starts_with("test result: FAILED. ") {
            names.extend(pool::failed_tests(&log[..read_to]).into_iter().flatten());
        }
    }
    if names.is_empty() {
        Ended::NamedNoFailedTest
    } else {
        Ended::CaughtBy(names)
    }
}

fn costs(root: &Path, package: &str, target: &str) -> anyhow::Result<Vec<Test>> {
    let which = [format!("--package={package}"), String::from(target)];
    let executables = build::executables(root, &which)?;
    let [executable] = executables.as_slice() else {
        bail!("{target} of {package} is not one test executable");
    };
    let ignored = names_listed(executable, &["--ignored"])?;
    names_listed(executable, &[])?
        .into_iter()
        .filter(|name| !ignored.contains(name))
        .map(|name| {
            let cpu_ms = cpu_ms_alone(executable, &name)?;
            Ok(Test { name, cpu_ms })
        })
        .collect()
}

fn names_listed(executable: &Executable, args: &[&str]) -> anyhow::Result<Vec<String>> {
    let output = executable
        .command(1)
        .args(["--list", "--format=terse"])
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "{} could not list its tests",
        executable.title
    );
    Ok(String::from_utf8(output.stdout)?
        .lines()
        .filter_map(|line| line.strip_suffix(": test"))
        .map(String::from)
        .collect())
}

fn cpu_ms_alone(executable: &Executable, name: &str) -> anyhow::Result<u64> {
    let test = executable.command(1);
    let mut timed = Command::new("sh");
    timed
        .args(["-c", RUN_THEN_PRINT_TIMES, "sh"])
        .arg(test.get_program())
        .args([name, "--exact"])
        .stdin(Stdio::null());
    if let Some(directory) = test.get_current_dir() {
        timed.current_dir(directory);
    }
    for (variable, value) in test.get_envs() {
        match value {
            Some(value) => timed.env(variable, value),
            None => timed.env_remove(variable),
        };
    }
    let output = timed.output()?;
    ensure!(
        output.status.success(),
        "{name} fails when it runs alone, so its cost cannot be measured: repair it first"
    );
    cpu_ms_of_children(&String::from_utf8_lossy(&output.stdout))
}

fn cpu_ms_of_children(times: &str) -> anyhow::Result<u64> {
    let of_children = times.lines().nth(1).and_then(|line| {
        line.split_whitespace().try_fold(0.0, |sum, time| {
            let (minutes, seconds) = time.strip_suffix('s')?.split_once('m')?;
            let minutes: f64 = minutes.parse().ok()?;
            let seconds: f64 = seconds.replace(',', ".").parse().ok()?;
            Some(sum + minutes * 60.0 + seconds)
        })
    });
    let seconds = of_children.with_context(|| format!("sh printed its times as {times:?}"))?;
    Ok(std::time::Duration::try_from_secs_f64(seconds)?
        .as_millis()
        .try_into()?)
}

fn keep(root: &Path, worth: &Worth) -> anyhow::Result<PathBuf> {
    let name = worth.target.trim_start_matches("--test=");
    let name = name.trim_start_matches("--");
    let text = serde_json::to_string_pretty(worth)?;
    let mut number = 1;
    loop {
        let path = root
            .join(KEPT_IN)
            .join(format!("{}-{name}-{number}.json", worth.package));
        match std::fs::File::create_new(&path) {
            Ok(mut file) => {
                std::io::Write::write_all(&mut file, text.as_bytes())?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => number += 1,
            Err(error) => {
                return Err(error).with_context(|| format!("cannot write {}", path.display()));
            }
        }
    }
}

impl Worth {
    fn caught(&self) -> impl Iterator<Item = (&Made, &BTreeSet<String>)> {
        self.breaks.iter().filter_map(|broken| match &broken.ended {
            Ended::CaughtBy(tests) => Some((&broken.made, tests)),
            _ => None,
        })
    }

    fn ended(&self, how: &Ended) -> Vec<&str> {
        self.breaks
            .iter()
            .filter(|broken| broken.ended == *how)
            .map(|broken| broken.made.name.as_str())
            .collect()
    }
}

fn cheap_set<'a>(tests: &'a [Test], caught: &[&BTreeSet<String>]) -> Vec<&'a Test> {
    let mut left = caught.to_vec();
    let mut chosen: Vec<&Test> = Vec::new();
    while let Some((test, _)) = tests
        .iter()
        .map(|test| {
            let catches = left.iter().filter(|by| by.contains(&test.name)).count();
            (test, catches as u64)
        })
        .filter(|(_, catches)| *catches > 0)
        .max_by_key(|(test, catches)| (catches * 1_000_000 / test.cpu_ms.max(1), *catches))
    {
        left.retain(|by| !by.contains(&test.name));
        chosen.push(test);
    }
    chosen.sort_by_key(|test| Reverse(test.cpu_ms));
    for test in chosen.clone() {
        let others_catch_all = caught
            .iter()
            .filter(|by| by.contains(&test.name))
            .all(|by| {
                chosen
                    .iter()
                    .any(|other| other.name != test.name && by.contains(&other.name))
            });
        if others_catch_all {
            chosen.retain(|kept| kept.name != test.name);
        }
    }
    chosen
}

fn report(worth: &Worth) -> anyhow::Result<String> {
    let caught: Vec<(&Made, &BTreeSet<String>)> = worth.caught().collect();
    let by: Vec<&BTreeSet<String>> = caught.iter().map(|(_, by)| *by).collect();
    let missed = worth.ended(&Ended::CaughtByNone);
    let mut text = String::new();
    writeln!(
        text,
        "\n{} {}: {} tests, {} breaks made of {} possible\n{} caught, {} caught by none, and apart from those: {} did not build, {} timed out, {} ended without naming a failed test\n",
        worth.package,
        worth.target,
        worth.tests.len(),
        worth.breaks.len(),
        worth.possible,
        caught.len(),
        missed.len(),
        worth.ended(&Ended::DidNotBuild).len(),
        worth.ended(&Ended::TimedOut).len(),
        worth.ended(&Ended::NamedNoFailedTest).len(),
    )?;
    writeln!(text, "{:>8} {:>7} {:>6}  test", "cpu ms", "caught", "alone")?;
    let mut tests: Vec<&Test> = worth.tests.iter().collect();
    tests.sort_by_key(|test| Reverse(test.cpu_ms));
    for test in tests {
        let catches = by.iter().filter(|by| by.contains(&test.name));
        let alone = catches.clone().filter(|by| by.len() == 1).count();
        writeln!(
            text,
            "{:>8} {:>7} {alone:>6}  {}",
            test.cpu_ms,
            catches.count(),
            test.name
        )?;
    }
    let cheap = cheap_set(&worth.tests, &by);
    writeln!(
        text,
        "\n{} of {} tests catch all that was caught, for {} of {} ms:",
        cheap.len(),
        worth.tests.len(),
        cheap.iter().map(|test| test.cpu_ms).sum::<u64>(),
        worth.tests.iter().map(|test| test.cpu_ms).sum::<u64>(),
    )?;
    for test in cheap {
        writeln!(text, "  {}", test.name)?;
    }
    writeln!(text, "\nCaught by {FEW} tests or fewer:")?;
    for (made, by) in caught.iter().filter(|(_, by)| by.len() <= FEW) {
        writeln!(text, "  {}", made.name)?;
        for test in *by {
            writeln!(text, "    {test}")?;
        }
    }
    writeln!(text, "\nCaught by none:")?;
    for name in missed {
        writeln!(text, "  {name}")?;
    }
    Ok(text)
}

fn still_caught(before: &Worth, now: &[Break]) -> anyhow::Result<String> {
    let mut lost = Vec::new();
    for (was, by) in before.caught() {
        let found = now.iter().find(|broken| broken.made.is_the_same_edit(was));
        let why = match found.map(|broken| &broken.ended) {
            Some(Ended::CaughtBy(_)) => continue,
            Some(Ended::CaughtByNone) => "no test catches it",
            Some(Ended::DidNotBuild) => "it no longer builds, so it shows nothing",
            Some(Ended::TimedOut) => "it timed out, so it shows nothing",
            Some(Ended::NamedNoFailedTest) => "the tests ended without naming one that failed",
            None => "the code it broke has changed: measure again",
        };
        let name = found.map_or(&was.name, |broken| &broken.made.name);
        let by = Vec::from_iter(by.iter().map(String::as_str)).join(", ");
        lost.push(format!("  {name}\n    {why}. Before: {by}"));
    }
    let count = before.caught().count();
    if lost.is_empty() {
        return Ok(format!("all {count} breaks caught before are still caught"));
    }
    bail!(
        "{} of {count} breaks caught before are not shown to be caught now:\n{}",
        lost.len(),
        lost.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const FILE: &str = "crates/a/src/a.rs";
    const TIMED_OUT: &str = "Timeout";
    const NOT_BUILT: &str = "Unviable";

    fn mutant(line: usize, edit: &str) -> Value {
        json!({
            "name": format!("{FILE}:{line}:5: {edit}"),
            "file": FILE,
            "span": {"start": {"line": line, "column": 5}, "end": {"line": line, "column": 9}},
        })
    }

    fn listed(mutants: &[Value]) -> Vec<Made> {
        numbered(serde_json::from_value(Value::from(mutants)).unwrap())
    }

    fn log_of(failed: &[&str]) -> String {
        format!(
            "running 4 tests\ntest {} ... a child wrote here\nFAILED\n\nfailures:\n\n---- {} stdout ----\nfailures:\n    quoted\n\nfailures:\n    {}\n\ntest result: FAILED. 0 passed; {} failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\nerror: 1 target failed:\n    `-p a --test a`\n",
            failed[0],
            failed[0],
            failed.join("\n    "),
            failed.len()
        )
    }

    fn read_back(ended: &[(Value, &str, String)]) -> Vec<Break> {
        let directory = tempfile::tempdir().unwrap();
        let mut outcomes =
            vec![json!({"scenario": "Baseline", "summary": "Success", "log_path": "baseline.log"})];
        for (at, (mutant, summary, log)) in ended.iter().enumerate() {
            let log_path = format!("{at}.log");
            std::fs::write(directory.path().join(&log_path), log).unwrap();
            outcomes.push(json!({
                "scenario": {"Mutant": mutant}, "summary": summary, "log_path": log_path,
            }));
        }
        std::fs::write(
            directory.path().join("outcomes.json"),
            json!({"outcomes": outcomes}).to_string(),
        )
        .unwrap();
        let made = listed(&Vec::from_iter(
            ended.iter().map(|(mutant, ..)| mutant.clone()),
        ));
        read(directory.path(), &made.iter().collect::<Vec<_>>()).unwrap()
    }

    fn caught(line: usize, edit: &str, by: &[&str]) -> (Value, &'static str, String) {
        (mutant(line, edit), "CaughtMutant", log_of(by))
    }

    fn missed(line: usize, edit: &str) -> (Value, &'static str, String) {
        (mutant(line, edit), "MissedMutant", String::new())
    }

    fn worth(tests: &[(&str, u64)], breaks: Vec<Break>) -> Worth {
        Worth {
            package: String::from("a"),
            target: String::from("--test=a"),
            possible: 9,
            tests: tests
                .iter()
                .map(|(name, cpu_ms)| Test {
                    name: String::from(*name),
                    cpu_ms: *cpu_ms,
                })
                .collect(),
            breaks,
        }
    }

    #[test]
    fn the_report_ranks_the_tests_and_its_cheap_set_misses_nothing_and_holds_no_spare_test() {
        let measured = worth(
            &[("idle", 9), ("first", 20), ("left", 30), ("right", 31)],
            read_back(&[
                caught(1, "one", &["first", "left"]),
                caught(2, "two", &["first", "right"]),
                caught(3, "three", &["left"]),
                caught(4, "four", &["right"]),
                caught(5, "five", &["first", "left", "right"]),
                missed(6, "six"),
                (mutant(7, "seven"), NOT_BUILT, String::new()),
                (mutant(8, "eight"), TIMED_OUT, log_of(&["idle"])),
                (
                    mutant(9, "nine"),
                    "CaughtMutant",
                    String::from("signal: 6, SIGABRT"),
                ),
            ]),
        );
        assert_eq!(
            report(&measured).unwrap(),
            "
a --test=a: 4 tests, 9 breaks made of 9 possible
5 caught, 1 caught by none, and apart from those: 1 did not build, 1 timed out, 1 ended without naming a failed test

  cpu ms  caught  alone  test
      31       3      1  right
      30       3      1  left
      20       3      0  first
       9       0      0  idle

2 of 4 tests catch all that was caught, for 61 of 90 ms:
  right
  left

Caught by 2 tests or fewer:
  crates/a/src/a.rs:1:5: one
    first
    left
  crates/a/src/a.rs:2:5: two
    first
    right
  crates/a/src/a.rs:3:5: three
    left
  crates/a/src/a.rs:4:5: four
    right

Caught by none:
  crates/a/src/a.rs:6:5: six
"
        );
    }

    #[test]
    fn a_break_only_a_removed_test_caught_fails_the_second_run_by_name() {
        let before = worth(
            &[("kept", 1), ("removed", 1)],
            read_back(&[
                caught(3, "negate", &["kept", "removed"]),
                caught(7, "negate", &["removed"]),
                missed(9, "empty"),
            ]),
        );
        let kept = serde_json::to_string(&before).unwrap();
        let before: Worth = serde_json::from_str(&kept).unwrap();

        let as_strong = read_back(&[
            caught(4, "negate", &["kept"]),
            caught(8, "negate", &["moved::here"]),
        ]);
        assert_eq!(
            still_caught(&before, &as_strong).unwrap(),
            "all 2 breaks caught before are still caught"
        );

        for (second, why) in [
            (missed(8, "negate"), "no test catches it"),
            ((mutant(8, "negate"), TIMED_OUT, String::new()), "timed out"),
            (caught(8, "other", &["kept"]), "measure again"),
        ] {
            let error = still_caught(
                &before,
                &read_back(&[caught(4, "negate", &["kept"]), second]),
            )
            .unwrap_err();
            assert_eq!(
                crate::error_exit(&error),
                std::process::ExitCode::FAILURE,
                "{error}"
            );
            let refused = error.to_string();
            assert!(refused.starts_with("1 of 2 breaks"), "{refused}");
            for part in [": negate\n", why, "Before: removed"] {
                assert!(refused.contains(part), "{part}: {refused}");
            }
        }
    }

    #[test]
    fn failed_tests_of_every_executable_in_a_log_are_named() {
        let log = log_of(&["b", "a"]) + &log_of(&["tests::unit"]);
        let names = ["a", "b", "tests::unit"].map(String::from);
        assert_eq!(caught_by(&log), Ended::CaughtBy(names.into()));
    }

    #[test]
    fn fewer_breaks_than_possible_are_spread_over_the_whole_file() {
        let made = listed(&Vec::from_iter((0..10).map(|line| mutant(line, "edit"))));
        let nth =
            |most| Vec::from_iter(spread(&made, most).iter().map(|made| made.nth_of_this_edit));
        assert_eq!(nth(4), [1, 3, 6, 8]);
        assert_eq!(nth(60).len(), 10);
    }

    #[test]
    fn only_the_lines_of_the_chosen_breaks_are_in_the_diff_since_the_name_filter_lets_some_pass() {
        assert_eq!(
            diff_that_adds(FILE, "a\nb\n  c\nd\n", &BTreeSet::from([1, 3])).unwrap(),
            format!("--- a/{FILE}\n+++ b/{FILE}\n@@ -0,0 +1,1 @@\n+a\n@@ -1,0 +3,1 @@\n+  c\n")
        );
    }

    #[test]
    fn the_cost_of_a_test_is_the_time_of_the_children_in_either_shells_form() {
        for times in [
            "0m0.002s 0m0.001s\n1m2.250s 0m0.500s\n",
            "0m0,002s 0m0,001s\n1m2,250s 0m0,500s\n",
            "0m0.000000s 0m0.000000s\n1m2.250000s 0m0.500000s\n",
        ] {
            assert_eq!(cpu_ms_of_children(times).unwrap(), 62_750);
        }
        assert!(cpu_ms_of_children("").is_err());
    }

    #[test]
    fn the_copy_leaves_out_what_git_ignores() {
        assert!(
            mutants(Path::new("."))
                .get_args()
                .any(|arg| arg == "--gitignore=true"),
            "give cargo-mutants --gitignore=true: without it, it copies every unit's work tree and build under .wf/ along with the code"
        );
    }

    #[test]
    fn a_run_needs_a_target_and_breaks_or_a_result_to_make_again() {
        let parses = |args: &str| {
            let args = ["worth"].into_iter().chain(args.split_whitespace());
            Asked::try_parse_from(args).is_ok()
        };
        assert!(parses("-p a --test a --breaks a.rs --most 9"));
        assert!(parses("--again kept.json"));
        assert!(parses("--again kept.json --test moved --lib"));
        for refused in [
            "",
            "-p a --breaks a.rs",
            "-p a --test a",
            "-p a --test a --breaks a.rs --most 0",
            "--again kept.json --breaks a.rs",
        ] {
            assert!(!parses(refused), "{refused}");
        }
    }
}
