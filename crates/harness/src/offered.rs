use std::path::Path;
use std::process::ExitCode;
use std::sync::OnceLock;

use serde::Deserialize;
use wf::anyhow::{self, Context};
use wf::{Factory, Hand, JobTarget, clap};

use crate::on_edit::{self, Edited};
use crate::{check, chosen_tests, test_target};

pub const COMMAND: &str = "refuse-offered";
const CLAUDE_CODE_BLOCKS_ON: u8 = 2;

static REFUSED: OnceLock<String> = OnceLock::new();

pub fn register(factory: Factory) -> Factory {
    factory.command(
        clap::Command::new(COMMAND)
            .about("Answer Claude Code's hooks in a session: as PreToolUse, refuse a shell command that a job or check the session was offered runs; as PostToolUse, print the guide its arm gives at the first edit under the guide's paths")
            .hide(true),
        |_, hand| run(hand),
    )
}

pub fn hook() -> String {
    format!(r#"eval "set -- $WF_SUBMIT"; exec "$1" {COMMAND} --quiet"#)
}

pub fn exit_code(ran: ExitCode) -> ExitCode {
    match REFUSED.get() {
        Some(instead) => {
            eprintln!("{instead}");
            ExitCode::from(CLAUDE_CODE_BLOCKS_ON)
        }
        None => ran,
    }
}

#[derive(Deserialize)]
#[serde(tag = "hook_event_name")]
enum HookInput {
    PreToolUse {
        session_id: Option<String>,
        tool_input: ShellCall,
    },
    PostToolUse(Edited),
}

#[derive(Deserialize)]
struct ShellCall {
    command: String,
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
    fn in_words(&self) -> String {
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
            Runs::TheSame => format!(
                "Not run in the shell, where it cannot wait for memory: call {tool} ({served}) with {field} {name}{target}, which runs this same command."
            ),
            Runs::AllButTheTests => format!(
                "Not run: this unit is handed over after the tests you choose, and the whole check runs only at the merge. For the lints and Clippy, call {tool} ({served}) with {field} {name}{target}. Run the tests your change can break with start_job, and name them with {}.",
                chosen_tests::TOOL
            ),
        }
    }
}

fn run(hand: &mut Hand<'_>) -> anyhow::Result<()> {
    match hook_input(std::io::stdin()) {
        Some(HookInput::PreToolUse {
            session_id,
            tool_input,
        }) => refuse_offered(hand, session_id.as_deref(), &tool_input.command),
        Some(HookInput::PostToolUse(edited)) => on_edit::deliver(hand, &edited),
        None => Ok(()),
    }
}

fn refuse_offered(hand: &Hand<'_>, session_id: Option<&str>, command: &str) -> anyhow::Result<()> {
    let Some(session) = session(hand.state_dir())? else {
        return Ok(());
    };
    let takes = test_target::job_target();
    let Some(instead) = instead(&session.offered, command, &takes, hand.root().ok()) else {
        return Ok(());
    };
    tracing::info!(
        name: "shell.refused",
        unit = session.unit,
        attempt = session.attempt,
        effect = session.effect,
        session = session_id,
        tool = instead.tool,
        run = instead.name,
        target = instead.target,
        command,
        "shell.refused"
    );
    REFUSED.get_or_init(|| instead.in_words());
    Ok(())
}

fn hook_input(input: impl std::io::Read) -> Option<HookInput> {
    serde_json::from_reader(input).ok()
}

pub fn session(state_dir: &Path) -> anyhow::Result<Option<Session>> {
    let Some(effect) = std::env::var(lane::WF_EFFECT)
        .ok()
        .and_then(|effect| effect.parse::<i64>().ok())
    else {
        return Ok(None);
    };
    let reader = logdb::Reader::open(
        &wf::log_path(state_dir),
        Some(&state_dir.join(wf::DATABASE_FILE)),
    )?;
    let found = reader.query(&format!(
        "SELECT unit, attempt, input FROM state.effect WHERE id = {effect} AND kind = 'session'"
    ))?;
    let Some([unit, attempt, input]) = found.rows.first().map(Vec::as_slice) else {
        return Ok(None);
    };
    Ok(Some(Session {
        unit: unit.as_i64().context("an effect row names no unit")?,
        attempt: attempt.as_i64().context("an effect row names no attempt")?,
        effect,
        offered: serde_json::from_str(input.as_str().unwrap_or_default())
            .with_context(|| format!("cannot read what effect {effect} offered its session"))?,
    }))
}

fn words(command: &str) -> Vec<&str> {
    command
        .trim()
        .split(' ')
        .filter(|word| !word.is_empty())
        .collect()
}

fn instead(
    offered: &Offered,
    command: &str,
    takes: &JobTarget,
    root: Option<&Path>,
) -> Option<Instead> {
    let typed = words(command);
    let runs = |run: &Named| words(&lane::shell_join(&run.command)) == typed;
    let whole = |tool, run: &Named| Instead {
        tool,
        name: run.name.clone(),
        target: None,
        runs: Runs::TheSame,
    };
    let whole_check = lane::shell_join(&check().command);
    if words(&whole_check) == typed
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
    let base = lane::shell_join(&job.command);
    let target = typed.strip_prefix(words(&base).as_slice())?.join(" ");
    (takes.args)(root?, &target).ok()?;
    Some(Instead {
        target: Some(target),
        ..whole(lane::START_JOB_TOOL, job)
    })
}

#[cfg(test)]
mod tests {
    use wf::json;

    use super::*;
    use crate::cargo_jobs;

    fn refused(offered: wf::Value, command: &str) -> Option<String> {
        let offered: Offered = serde_json::from_value(offered).unwrap();
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        instead(&offered, command, &test_target::job_target(), Some(here))
            .map(|instead| instead.in_words())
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
            "cargo test -p lane --test pull_request_lands | tail",
            "cargo test\n-p lane --test pull_request_lands",
            "cargo test -p nope --lib",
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

    #[test]
    fn input_that_is_neither_a_shell_call_nor_a_finished_edit_is_not_read() {
        for input in [
            "",
            "{",
            "[]",
            r#"{"tool_input":{"command":"a"}}"#,
            r#"{"hook_event_name":"PreToolUse","tool_input":{"file_path":"a"}}"#,
            r#"{"hook_event_name":"PostToolUse","session_id":"s","tool_name":"Bash","tool_input":{"command":"a"}}"#,
            r#"{"hook_event_name":"Stop","session_id":"s"}"#,
        ] {
            assert!(hook_input(input.as_bytes()).is_none(), "{input:?}");
        }
    }
}
