use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::SignedDuration;
use lane::{
    CopyAsk, CopyRun, DEFAULT_CHECK_WAIT, MAX_CHECK_WAIT, NEW_TESTS_TOOL, OwnerCopies, OwnerCopy,
    OwnerScope, Run, Unanswered, shell_join,
};
use proof::{NewTests, Reading, new_tests, readings_table, tests_added};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::mcp::{JobTarget, Served, Server, TargetOf, target_args};
use crate::output;
use crate::tool_answer::Answer;

pub const IN_A_COPY: &str = "new-tests-in-a-copy";
const THE_LAST_COMMIT: &str = "HEAD";
const RUNS_OF_THE_COMMAND: i32 = 2;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Found {
    Readings { table: String, all_told: bool },
    CouldNotTell { why: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewTestsArgs {
    check: String,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    base: Option<String>,
    #[serde(default, skip_serializing)]
    wait_seconds: Option<u64>,
    #[serde(default, skip_serializing)]
    restart: bool,
}

pub fn prove_in_a_copy(
    state_dir: &Path,
    base: &str,
    command: &[OsString],
) -> anyhow::Result<ExitCode> {
    let dir = std::env::current_dir().context("cannot read the current directory")?;
    let copy = OwnerCopy::at(state_dir, &dir).with_context(|| {
        format!(
            "{} is no copy the {NEW_TESTS_TOOL} tool made, and this command removes the tree it runs in: call the tool instead",
            dir.display()
        )
    })?;
    let proved = new_tests(
        &dir,
        &NewTests {
            base,
            command,
            show: |output| std::io::stdout().write_all(output),
        },
    );
    let found = match &proved {
        Ok(added) => Found::Readings {
            table: readings_table(added),
            all_told: !added
                .iter()
                .any(|test| matches!(test.reading, Reading::CouldNotTell(_))),
        },
        Err(error) => Found::CouldNotTell {
            why: format!("{error:#}"),
        },
    };
    copy.keep_answer(&serde_json::to_string(&found)?)?;
    std::env::set_current_dir(state_dir)
        .with_context(|| format!("cannot leave the copy for {}", state_dir.display()))?;
    if let Err(error) = copy.remove_tree() {
        tracing::warn!(name: "copy.tree_kept", why = %error, "copy.tree_kept");
    }
    match found {
        Found::Readings { table, .. } => std::io::stdout()
            .write_all(table.as_bytes())
            .context("cannot print what was found")?,
        Found::CouldNotTell { why } => output::error(&anyhow::anyhow!(why)),
    }
    Ok(ExitCode::SUCCESS)
}

pub fn tool(scope: &OwnerScope, targets: &[JobTarget]) -> Value {
    let checks = scope.check_names();
    let mut tool = json!({
        "name": NEW_TESTS_TOOL,
        "description": "Show which tests you just wrote fail without the rest of your change, before anything is committed: a test that passes either way does not test the change. It runs the check's command twice on a copy of this checkout's files as they stand, uncommitted ones included, once as they are and once with everything but the tests taken back to base, and answers with a reading for each new test. This checkout, its index and its stash are not touched, so go on working meanwhile. It reads Rust tests, from output lines such as `test NAME ... ok`. With no new test it runs nothing. If still running, call new_tests again with the same check, target and base to keep waiting. Never poll with sleep in Bash.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "check": {
                    "type": "string",
                    "enum": checks,
                    "description": "The check whose command runs the new tests. The command must go on after a failure, as cargo test does with --no-fail-fast"
                },
                "base": {
                    "type": "string",
                    "default": THE_LAST_COMMIT,
                    "description": "The revision the change is counted from. Left out, it is the last commit, so the change is what is uncommitted. For work already committed, give the commit before it"
                },
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "How long to wait for both runs before answering; 0 starts them and answers at once"
                },
                "restart": {
                    "type": "boolean",
                    "default": false,
                    "description": "Stop the runs under way and start over on the files as they are now. Leave false to keep waiting"
                }
            },
            "required": ["check"],
            "additionalProperties": false
        }
    });
    let described: Vec<String> = targets
        .iter()
        .filter(|target| checks.contains(&target.job.as_str()))
        .map(|target| format!("{} needs one: {}.", target.job, target.description))
        .collect();
    if !described.is_empty() {
        tool["inputSchema"]["properties"]["target"] = json!({
            "type": "string",
            "description": format!("What the check runs on. {} Any other check takes none.", described.join(" "))
        });
    }
    tool
}

impl Server<'_> {
    pub(crate) fn new_tests(&mut self, arguments: Value) -> Answer {
        match self.hold() {
            Ok(None) => {}
            Ok(Some(claim)) => {
                return Answer::refused(format!(
                    "{NEW_TESTS_TOOL} reads this session's own checkout, and the session is working unit {} in a work tree of its own: call it when the session holds no unit",
                    claim.unit.id
                ));
            }
            Err(text) => return Answer::refused(text),
        }
        let Served::Owner(owner) = &mut self.session else {
            return Answer::refused(format!("{NEW_TESTS_TOOL} is for a session with no unit"));
        };
        let scope = owner.scope.clone();
        let mut copies = std::mem::take(&mut owner.copies);
        let mut unanswered = std::mem::take(&mut self.unanswered);
        let answer = self.new_tests_in(&scope, &mut copies, &mut unanswered, arguments);
        self.unanswered = unanswered;
        if let Served::Owner(owner) = &mut self.session {
            owner.copies = copies;
        }
        answer.unwrap_or_else(Answer::refused)
    }

    fn new_tests_in(
        &mut self,
        scope: &OwnerScope,
        copies: &mut OwnerCopies,
        unanswered: &mut Unanswered,
        arguments: Value,
    ) -> Result<Answer, String> {
        let shape = format!(
            "{NEW_TESTS_TOOL} takes check, one of: {}; target, for a check that needs one; base, a revision; wait_seconds, from 0 to {}; and restart, true or false",
            scope.check_names().join(", "),
            MAX_CHECK_WAIT.as_secs()
        );
        let args: NewTestsArgs =
            serde_json::from_value(arguments).map_err(|error| format!("{shape}: {error}"))?;
        let wait = crate::owner_take::waited(args.wait_seconds, &shape)?;
        let check = scope
            .may_run
            .iter()
            .map(|check| &check.run)
            .find(|check| check.name == args.check)
            .ok_or_else(|| format!("{shape}: {:?} is no check here", args.check))?;
        let more = target_args(
            self.job_targets,
            &TargetOf {
                tool: NEW_TESTS_TOOL,
                what: "check",
                name: &args.check,
                target: args.target.as_deref(),
            },
            &scope.checkout,
        )?;
        let base = args.base.as_deref().unwrap_or(THE_LAST_COMMIT);
        let command = [check.command.clone(), more].concat();
        let shown = shell_join(&command);
        let mut run = Run {
            name: [
                Some(NEW_TESTS_TOOL),
                Some(&args.check),
                args.target.as_deref(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" "),
            time_limit: check.time_limit.saturating_mul(RUNS_OF_THE_COMMAND),
            ..Run::from(check)
        };
        let asked = serde_json::to_string(&args).map_err(|error| error.to_string())?;
        let lane_error = |error: lane::Error| error.to_string();
        let under_way = scope.copy_under_way(&mut self.runner(), copies, &asked);
        let ran = match under_way.map_err(lane_error)? {
            Some(job) if !args.restart => scope.follow_copy(
                &mut self.runner(),
                copies,
                job,
                &CopyAsk {
                    asked: &asked,
                    run: &run,
                    wait,
                },
                unanswered,
            ),
            under_way => {
                if let Some(job) = under_way {
                    scope
                        .give_up_copy(&mut self.runner(), copies, job, unanswered)
                        .map_err(lane_error)?;
                }
                let files = scope.files_as_they_stand().map_err(lane_error)?;
                let added = tests_added(&scope.checkout, base, &files)
                    .map_err(|error| format!("{error:#}"))?;
                if added.tests == 0 {
                    return Ok(Answer::ok(format!(
                        "The files as they stand add no test to {base}, so nothing was run. For tests that are committed already, give base the commit before them."
                    )));
                }
                run.command = [self.new_tests_command.clone(), vec![added.base]].concat();
                run.command.push(String::from("--"));
                run.command.extend(command);
                scope.run_in_a_copy(
                    &mut self.runner(),
                    copies,
                    &files,
                    &CopyAsk {
                        asked: &asked,
                        run: &run,
                        wait,
                    },
                    unanswered,
                )
            }
        };
        let ran = ran.map_err(lane_error)?;
        if let CopyRun::Running { job, .. } = &ran {
            self.remember_started(&run.name, *job);
        }
        let read_on = match &ran {
            CopyRun::Ended { files, .. } | CopyRun::Running { files, .. } => Some(files),
            CopyRun::WaitingForRoom { .. } | CopyRun::NotPrepared { .. } => None,
        };
        let since = match (read_on, scope.files_as_they_stand()) {
            (Some(files), Ok(now)) if now != *files => {
                " The checkout's files have changed since the copy was made, and this says nothing about the change."
            }
            _ => "",
        };
        Ok(Answer::ok(in_words(&ran, &shown, since)))
    }
}

fn whole_seconds(duration: SignedDuration) -> SignedDuration {
    SignedDuration::from_secs(duration.as_secs())
}

fn in_words(ran: &CopyRun, command: &str, since: &str) -> String {
    match ran {
        CopyRun::Ended {
            ran,
            answer,
            output_tail,
            ..
        } => {
            let found = answer
                .as_deref()
                .and_then(|answer| serde_json::from_str(answer).ok())
                .unwrap_or_else(|| Found::CouldNotTell {
                    why: format!("the runs ended without an answer: {}", ran.how),
                });
            let output = format!(
                "Full output for job {} is in {}.",
                ran.job,
                ran.output.display()
            );
            match found {
                Found::Readings {
                    table,
                    all_told: true,
                } => format!("{table}\nRead from `{command}` on a copy.{since} {output}"),
                Found::Readings {
                    table,
                    all_told: false,
                } => format!(
                    "{table}\nRead from `{command}` on a copy.{since} {output} It ends:\n{output_tail}"
                ),
                Found::CouldNotTell { why } => format!(
                    "could not tell which new tests fail without the change: {why}.{since} {output} It ends:\n{output_tail}"
                ),
            }
        }
        CopyRun::Running {
            job,
            since: started,
            ran,
            time_limit,
            output,
            ..
        } => format!(
            "still running `{command}` on a copy: it started at {started}, {:#} ago, and is stopped at its limit of {time_limit:#} for both runs, or when this session ends.{since} Call {NEW_TESTS_TOOL} with the same check, target and base to keep waiting; do not poll it with sleep in Bash. Full output for job {job} is in {}.",
            whole_seconds(*ran),
            output.display()
        ),
        CopyRun::WaitingForRoom { no_room } => {
            format!("nothing has started: {no_room}. Call {NEW_TESTS_TOOL} again to try again.")
        }
        CopyRun::NotPrepared { why } => format!(
            "could not tell which new tests fail without the change: preparing the copy failed, so nothing was run: {why}"
        ),
    }
}
