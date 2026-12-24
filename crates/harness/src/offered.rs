use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Deserialize;
use wf::anyhow::{self, Context};
use wf::guard::{Advice, Answer, Asked, Example, Examples, Found, Guard, Pattern};
use wf::report::shell::{Placed, Variables, is_complete, pipelines, placed, words_that_run};
use wf::{Hand, JobTarget, SignedDuration};

use crate::{cargo_jobs, check, chosen_tests, test_target};

const CANNOT_WAIT: &str = "Not run in the shell, where it cannot wait for memory.";
pub const LONGEST_LOOK: SignedDuration = SignedDuration::from_secs(50);
const FOR_GIT_AND_CARGO: u64 = 20;
const _: () = assert!(
    LONGEST_LOOK.unsigned_abs().as_secs() >= os::SQLITE_BUSY_FOR.as_secs() + FOR_GIT_AND_CARGO,
    "raise LONGEST_LOOK: the look waits for a locked database, then runs git and cargo metadata, and a look over its limit lets the command run in the shell"
);

pub fn guard() -> Guard {
    Guard {
        name: String::from("offered"),
        stops: Pattern::Where(may_be_offered),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(CANNOT_WAIT),
            instead: format!(
                "Call {} or {} with the check or job that runs this same command.",
                lane::RUN_CHECK_TOOL,
                lane::START_JOB_TOOL
            ),
        },
        examples: Examples {
            stopped: [
                "cargo xtask check",
                "cargo xtask quick",
                " cargo build  --workspace --all-targets\n",
                "cargo test",
                "cargo test  -p lane --test   pull_request_lands",
                "cargo test -p lane --lib",
                "cargo test -p lane --test pull_request_lands 2>&1 | tail",
                "cargo test\n-p lane --test pull_request_lands",
                "cargo test -p lane --test check_runs -p tracker --test news",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "",
                "cargo",
                "cargo build",
                "cargo fmt --all",
                "cargo test -p lane",
                "cargo test -p lane one_test",
                "cargo test -p lane --test pull_request_lands one_test",
                "cargo test -p lane --test pull_request_lands -- one_test",
                "cargo test -p lane --test pull_request_lands one_test | tail",
                "cargo test -p lane --test pull_request_lands | grep 'a",
                "ssh host cargo xtask check",
                "git commit -m 'Run cargo xtask check'",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(what_the_session_was_offered),
    }
}

fn may_be_offered(asked: &Asked<'_>) -> bool {
    let jobs = cargo_jobs();
    let whole: Vec<Vec<String>> = [check().command, chosen_tests::but_tests().command]
        .iter()
        .chain(jobs.iter().map(|job| &job.command))
        .map(|command| words_that_run(command))
        .collect();
    let takes = test_target::job_target();
    let with_a_target: Vec<Vec<String>> = jobs
        .iter()
        .filter(|job| job.name == takes.job)
        .map(|job| words_that_run(&job.command))
        .collect();
    typed(asked).iter().any(|command| {
        whole.contains(&command.words)
            || with_a_target.iter().any(|job| {
                command
                    .words
                    .strip_prefix(job.as_slice())
                    .is_some_and(test_target::has_the_form_of_targets)
            })
    })
}

fn typed(asked: &Asked<'_>) -> Vec<Placed> {
    asked
        .command()
        .filter(|command| is_complete(command))
        .map_or_else(Vec::new, |command| {
            let home =
                std::env::home_dir().map(|home| (String::from("HOME"), home.display().to_string()));
            let variables: Variables = home.into_iter().collect();
            placed(&pipelines(command), &asked.event().folder, variables)
        })
}

fn what_the_session_was_offered(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    let (Some(step), Ok(root)) = (asked.event().step, hand.root()) else {
        return Ok(None);
    };
    let Some(session) = session(hand.state_dir(), step.effect)? else {
        return Ok(None);
    };
    let takes = test_target::job_target();
    Ok(typed(asked)
        .iter()
        .filter(|command| command.runs_within(root))
        .find_map(|command| instead(&session.offered, &command.words, &takes, root))
        .map(|instead| Found {
            answer: Answer::Refuse,
            advice: instead.advice(),
        }))
}

#[derive(Debug, Deserialize)]
struct Offered {
    #[serde(default)]
    may_run: Vec<Named>,
    #[serde(default)]
    may_start: Vec<Named>,
}

#[derive(Debug, Deserialize)]
struct Named {
    name: String,
    command: Vec<String>,
}

pub struct Session {
    pub unit: i64,
    pub attempt: i64,
    pub effect: i64,
    offered: Offered,
}

#[derive(Debug, PartialEq, Eq)]
struct Instead {
    tool: &'static str,
    name: String,
    target: Option<String>,
    runs: Runs,
}

#[derive(Debug, PartialEq, Eq)]
enum Runs {
    TheSame,
    AllButTheTests,
}

impl Instead {
    fn advice(&self) -> Advice {
        let Instead {
            tool,
            name,
            target,
            runs,
        } = self;
        let served = lane::served_name(tool);
        let field = if *tool == lane::RUN_CHECK_TOOL {
            "check"
        } else {
            "name"
        };
        let target = target
            .as_ref()
            .map(|target| format!(" and target {target}"))
            .unwrap_or_default();
        match runs {
            Runs::TheSame => Advice {
                reason: String::from(CANNOT_WAIT),
                instead: format!(
                    "Call {tool} ({served}) with {field} {name}{target}, which runs this same command."
                ),
            },
            Runs::AllButTheTests => Advice {
                reason: String::from(
                    "Not run: this unit is handed over after the tests you choose, and the whole check runs only at the merge.",
                ),
                instead: format!(
                    "For the lints and Clippy, call {tool} ({served}) with {field} {name}{target}. Run the tests your change can break with start_job, and name them with {}.",
                    chosen_tests::TOOL
                ),
            },
        }
    }
}

pub fn session(state_dir: &Path, effect: i64) -> anyhow::Result<Option<Session>> {
    let mut state = Connection::open_with_flags(
        state_dir.join(wf::DATABASE_FILE),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    state.busy_handler(Some(os::retry_while_busy))?;
    let found = state
        .query_row(
            "SELECT unit, attempt, input FROM effect WHERE id = ?1 AND kind = 'session'",
            [effect],
            |row| {
                let input: String = row.get(2)?;
                Ok((row.get(0)?, row.get(1)?, input))
            },
        )
        .optional()?;
    let Some((unit, attempt, input)) = found else {
        return Ok(None);
    };
    Ok(Some(Session {
        unit,
        attempt,
        effect,
        offered: serde_json::from_str(&input)
            .with_context(|| format!("cannot read what effect {effect} offered its session"))?,
    }))
}

fn instead(offered: &Offered, typed: &[String], takes: &JobTarget, root: &Path) -> Option<Instead> {
    let runs = |run: &Named| words_that_run(&run.command) == typed;
    let whole = |tool, run: &Named| Instead {
        tool,
        name: run.name.clone(),
        target: None,
        runs: Runs::TheSame,
    };
    if words_that_run(&check().command) == typed
        && let Some(but_tests) = offered
            .may_run
            .iter()
            .find(|check| check.name == chosen_tests::BUT_TESTS)
    {
        return Some(Instead {
            runs: Runs::AllButTheTests,
            ..whole(lane::RUN_CHECK_TOOL, but_tests)
        });
    }
    if let Some(check) = offered.may_run.iter().find(|check| runs(check)) {
        return Some(whole(lane::RUN_CHECK_TOOL, check));
    }
    let takes_a_target = |job: &&Named| job.name == takes.job;
    if let Some(job) = offered.may_start.iter().find(|job| runs(job)) {
        return Some(Instead {
            target: takes_a_target(&job).then(|| takes.description.clone()),
            ..whole(lane::START_JOB_TOOL, job)
        });
    }
    let job = offered.may_start.iter().find(takes_a_target)?;
    let target = typed
        .strip_prefix(words_that_run(&job.command).as_slice())?
        .join(" ");
    let target = test_target::as_the_job_takes_them(root, &target).ok()?;
    Some(Instead {
        target: Some(target),
        ..whole(lane::START_JOB_TOOL, job)
    })
}

#[cfg(test)]
mod tests {
    use wf::json;

    use super::*;
    fn refused(offered: wf::Value, command: &str) -> Option<String> {
        let offered: Offered = serde_json::from_value(offered).unwrap();
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        placed(&pipelines(command), here, Variables::new())
            .iter()
            .find_map(|command| instead(&offered, &command.words, &test_target::job_target(), here))
            .map(|instead| instead.advice().instead)
    }

    #[test]
    fn a_command_this_factory_offers_is_refused_with_the_call_that_runs_it() {
        let offered = || json!({"may_run": [check()], "may_start": cargo_jobs()});
        for (command, call) in [
            (
                "cargo xtask check",
                "run_check (mcp__wf__run_check) with check xtask_check,",
            ),
            (
                " cargo build  --workspace --all-targets\n",
                "start_job (mcp__wf__start_job) with name build,",
            ),
            (
                "cargo test  -p lane --test   pull_request_lands",
                "with name test and target -p lane --test pull_request_lands,",
            ),
            (
                "cargo test -p harness --test offered",
                "with name test and target -p wfactory --test offered,",
            ),
            (
                "cargo test -p lane --test check_runs -p tracker --test news",
                "with name test and target -p lane --test check_runs -p tracker --test news,",
            ),
            (
                "cargo test",
                "with name test and target one Cargo target in this workspace, as -p PACKAGE",
            ),
        ] {
            let said = refused(offered(), command).unwrap_or_default();
            assert!(said.contains(call), "{command:?} gives {said:?}");
        }
        for command in [
            "",
            "cargo",
            "cargo build",
            "cargo test -p lane",
            "cargo test -p lane --test pull_request_lands one_test",
            "cargo test -p lane --test pull_request_lands -- one_test",
            "cargo test -p nope --lib",
            "cargo test -p lane --lib -p tracker --test news",
        ] {
            assert_eq!(refused(offered(), command), None, "{command:?}");
        }
    }

    #[test]
    fn a_unit_checked_by_chosen_tests_is_not_let_run_the_whole_check_in_the_shell() {
        let offered = json!({"may_run": [chosen_tests::but_tests()], "may_start": cargo_jobs()});
        let said = refused(offered.clone(), "cargo xtask check").unwrap_or_default();
        assert!(
            said.contains("with check xtask_check_but_tests") && said.contains(chosen_tests::TOOL),
            "{said:?}"
        );
        let same = refused(offered, "cargo xtask quick").unwrap_or_default();
        assert!(same.contains("runs this same command"), "{same:?}");
    }
}
