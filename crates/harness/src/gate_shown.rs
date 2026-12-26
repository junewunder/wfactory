use std::path::Path;

use lane::{CheckRan, RanAs, checks_ran};
use proof::{TestRun, tests_run};
use serde::{Deserialize, Serialize};
use store::Store;
use wf::{Check, Checked, Cx, Gathered, RedAtBase, ReviewAsk, Stop, UnitId, Workspace, anyhow};

pub const GATHERED: &str = "gate-result.txt";
pub const OBSERVED: &str = "gate_result";
const STATE: &str = "state.db";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GateShown {
    commit: String,
    chosen_tests_only: bool,
    runs: Result<Vec<CheckRan>, String>,
    red_at_base: Vec<String>,
    tests: Result<Vec<TestRun>, String>,
}

struct Asked<'a> {
    state_dir: &'a Path,
    unit: UnitId,
    attempt: u32,
    commit: &'a str,
    checks: &'a [Check],
}

impl Asked<'_> {
    fn runs(&self) -> anyhow::Result<Vec<CheckRan>> {
        let store = Store::open_to_read(&self.state_dir.join(STATE))?;
        let ran = checks_ran(store.sql()?, self.unit, self.attempt, self.commit)?;
        self.checks
            .iter()
            .filter_map(|check| match check {
                Check::Run(run) => Some(run),
                Check::MayChange(_) => None,
            })
            .map(|check| {
                ran.iter()
                    .find(|ran| ran.check == check.name && ran.command == check.command)
                    .cloned()
                    .ok_or_else(|| {
                        anyhow::anyhow!("no run of `{}` is recorded", check.command.join(" "))
                    })
            })
            .collect()
    }
}

fn output_of(ran: &CheckRan) -> anyhow::Result<String> {
    let command = ran.command.join(" ");
    let run = ran
        .run
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no job of `{command}` is recorded"))?;
    let output = std::fs::read(&run.output).map_err(|error| {
        anyhow::anyhow!(
            "the output of `{command}`, job {}, cannot be read: {error}",
            run.job
        )
    })?;
    let output = String::from_utf8_lossy(&output).into_owned();
    anyhow::ensure!(
        !output.lines().next().is_some_and(jobs::is_cut_note),
        "the output of `{command}`, job {}, was cut to its end",
        run.job
    );
    Ok(output)
}

fn tests_of(
    tree: &Path,
    since: anyhow::Result<String>,
    commit: &str,
    runs: &Result<Vec<CheckRan>, String>,
) -> anyhow::Result<Vec<TestRun>> {
    let runs = runs.as_ref().map_err(|why| anyhow::anyhow!("{why}"))?;
    let outputs = runs
        .iter()
        .map(output_of)
        .collect::<anyhow::Result<Vec<_>>>()?;
    tests_run(tree, &since?, commit, &outputs)
}

pub fn gather(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    checked: &Checked,
    checks: &[Check],
    chosen_tests_only: bool,
) -> Result<Option<Gathered>, Stop> {
    if cx.went_on_without_observing(OBSERVED)? {
        return Ok(None);
    }
    let repo = cx.repo().clone();
    let commit = checked.commit();
    let asked = Asked {
        state_dir: cx.state_dir(),
        unit: cx.unit(),
        attempt: cx.attempt(),
        commit,
        checks,
    };
    let shown = cx.observe(workspace, OBSERVED, |tree| {
        let runs = asked.runs().map_err(|error| format!("{error:#}"));
        let since = repo
            .own_changes_start(&tree.base, commit)
            .map_err(anyhow::Error::from);
        let tests = tests_of(&tree.path, since, commit, &runs);
        Ok::<_, String>(GateShown {
            commit: commit.to_owned(),
            chosen_tests_only,
            tests: tests.map_err(|error| format!("{error:#}")),
            runs,
            red_at_base: checked
                .red_at_base()
                .iter()
                .map(RedAtBase::describe)
                .collect(),
        })
    })?;
    cx.gather(workspace, GATHERED, |_| Ok::<_, String>(shown.to_text()))
        .map(Some)
}

pub fn tell_the_reviewer(ask: &mut ReviewAsk, shown: Gathered) {
    ask.prompt.push_str(&format!(
        " {} says what the gate ran on the commit it names, and whether each test the change adds ran there. You need not work that out from the sources. A new test that is not in the output has not been shown to run: find out why.",
        shown.name()
    ));
    ask.read_first.push(shown);
}

impl GateShown {
    fn to_text(&self) -> String {
        [
            format!(
                "What the gate showed about commit {}. It covers no later commit.",
                self.commit
            ),
            self.runs_in_words(),
            self.base_in_words(),
            self.tests_in_words(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
            + "\n"
    }

    fn runs_in_words(&self) -> String {
        let passed = self.red_at_base.is_empty();
        let what = match (self.chosen_tests_only, passed) {
            (false, true) => "The full check passed on it.",
            (false, false) => "The full check fails on it, and the gate let it through.",
            (true, true) => {
                "The lints, Clippy and the tests its session chose passed on it. The full check runs only at the merge, so a test in a target that was not chosen is not in the output."
            }
            (true, false) => {
                "The lints, Clippy and the tests its session chose ran on it. Some fail, and the gate let it through. The full check runs only at the merge, so a test in a target that was not chosen is not in the output."
            }
        };
        let runs = match &self.runs {
            Ok(runs) => runs.iter().map(run_in_words).collect::<Vec<_>>().join("\n"),
            Err(why) => format!("Which runs showed that is not known: {why}."),
        };
        format!("{what}\n{runs}")
    }

    fn base_in_words(&self) -> String {
        if self.red_at_base.is_empty() {
            return String::new();
        }
        format!(
            "The base was already red:\n- {}",
            self.red_at_base.join("\n- ")
        )
    }

    fn tests_in_words(&self) -> String {
        match &self.tests {
            Err(why) => format!("Nothing is known about the tests the change adds: {why}."),
            Ok(tests) if tests.is_empty() => {
                String::from("The harness found no test that the change adds.")
            }
            Ok(tests) => {
                let tests: Vec<String> = tests
                    .iter()
                    .map(|test| format!("- {}: {}: {}", test.file, test.name, test.seen))
                    .collect();
                format!(
                    "Each test the change adds, and what the output of these runs says of it. Tests a macro writes are not listed.\n{}",
                    tests.join("\n")
                )
            }
        }
    }
}

fn run_in_words(ran: &CheckRan) -> String {
    let command = ran.command.join(" ");
    let verdict = if ran.passed { "passed" } else { "failed" };
    let Some(run) = &ran.run else {
        return format!("- `{command}`: {verdict}");
    };
    let RanAs { job, ended_at, .. } = run;
    let ended = ended_at.map_or_else(String::new, |at| format!(", which ended at {at}"));
    if run.earlier {
        format!(
            "- `{command}`: {verdict} in an earlier run on the same files, job {job}{ended}, so it was not run again"
        )
    } else {
        format!("- `{command}`: {verdict}, as job {job}{ended}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_of_an_earlier_run_names_that_run() {
        let ran = CheckRan {
            check: String::from("xtask_check"),
            command: ["cargo", "xtask", "check"].map(String::from).into(),
            passed: true,
            run: Some(RanAs {
                job: 7,
                ended_at: Some(wf::Timestamp::UNIX_EPOCH),
                earlier: true,
                output: "7.out".into(),
            }),
        };
        assert_eq!(
            run_in_words(&ran),
            "- `cargo xtask check`: passed in an earlier run on the same files, job 7, which ended at 1970-01-01T00:00:00Z, so it was not run again"
        );
    }

    #[test]
    fn an_output_cut_to_its_end_is_not_read_as_a_whole_one() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("7.out");
        let ran = CheckRan {
            check: String::from("xtask_check"),
            command: ["cargo", "xtask", "check"].map(String::from).into(),
            passed: true,
            run: Some(RanAs {
                job: 7,
                ended_at: None,
                earlier: false,
                output: output.clone(),
            }),
        };
        let whole = "test works ... ok\n";
        std::fs::write(&output, whole).unwrap();
        assert_eq!(output_of(&ran).unwrap(), whole);
        let cut = format!(
            "wf took 90 bytes out of the start of this output at 2026-12-01T00:00:00Z, and its last 4000 bytes follow\n{whole}"
        );
        std::fs::write(&output, cut).unwrap();
        let why = output_of(&ran).unwrap_err().to_string();
        assert!(why.contains("job 7, was cut to its end"), "{why}");
        let nothing_known = tests_of(
            dir.path(),
            Ok(String::from("base")),
            "commit",
            &Ok(vec![ran]),
        );
        assert_eq!(nothing_known.unwrap_err().to_string(), why);
    }
}
