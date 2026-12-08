use std::fs::File;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use jiff::Timestamp;
use jobs::Ended;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use store::Store;
use tracker::{Task, TaskId};
use wait_timeout::ChildExt;

use crate::check::{Judged, RunCheck, output_tail, verdict_of};
use crate::clock::Clock;
use crate::session::Ask;
use crate::{Error, work_tree};

pub const TOOLS_SERVER: &str = "wf";
pub const SUBMIT_TOOL: &str = "submit";
pub const RUN_CHECK_TOOL: &str = "run_check";
pub const READ_INPUTS_TOOL: &str = "read_inputs";
pub const HARNESS_TOOLS: [&str; 3] = [SUBMIT_TOOL, RUN_CHECK_TOOL, READ_INPUTS_TOOL];
pub const TRIES_DIR: &str = "tries";

pub fn served_name(tool: &str) -> String {
    format!("mcp__{TOOLS_SERVER}__{tool}")
}

pub fn all_served_tools() -> String {
    format!("mcp__{TOOLS_SERVER}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionScope {
    pub task: Task,
    pub attempt: u32,
    pub effect: i64,
    pub ask: Ask,
    pub workspace: PathBuf,
}

pub fn session_scope(
    store: &Store,
    state_dir: &Path,
    task: TaskId,
    attempt: u32,
    effect: i64,
    now: Timestamp,
) -> Result<SessionScope, Error> {
    let input: Option<String> = store
        .sql()
        .query_row(
            "SELECT input FROM effect WHERE id = ?1 AND task = ?2 AND attempt = ?3 AND kind = 'session' AND result IS NULL",
            params![effect, task.0, attempt],
            |row| row.get(0),
        )
        .optional()?;
    let input = input.ok_or(Error::MovedOn)?;
    let ask: Ask = serde_json::from_str(&input).map_err(|_| Error::Corrupt {
        effect,
        column: "input",
        value: input.clone(),
    })?;
    let task = tracker::fence(store.sql(), task, attempt, now).map_err(|error| match error {
        tracker::Error::Stale { .. }
        | tracker::Error::LeaseLapsed { .. }
        | tracker::Error::NoSuchTask(_) => Error::MovedOn,
        other => Error::Tracker(other),
    })?;
    Ok(SessionScope {
        workspace: work_tree(state_dir, task.id, attempt),
        task,
        attempt,
        effect,
        ask,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tried {
    pub check: String,
    #[serde(flatten)]
    pub judged: Judged,
    pub output_tail: String,
    pub ms: u64,
}

impl Tried {
    pub fn passed(&self) -> bool {
        self.judged == Judged::Pass
    }

    pub fn in_words(&self) -> String {
        let verdict = match &self.judged {
            Judged::Pass => String::from("passed"),
            Judged::Fail { why, .. } => format!("failed: {why}"),
            Judged::NoVerdict { why } => format!("gave no verdict: {why}"),
        };
        format!(
            "the check {} {verdict}. This run is advisory: the gate runs it again after you submit.\n{}",
            self.check, self.output_tail
        )
    }
}

impl SessionScope {
    pub fn check_names(&self) -> Vec<&str> {
        self.ask
            .may_run
            .iter()
            .map(|check| check.name.as_str())
            .collect()
    }

    pub fn try_check(
        &self,
        state_dir: &Path,
        name: &str,
        clock: &dyn Clock,
    ) -> Result<Tried, Error> {
        let Some((index, check)) = self
            .ask
            .may_run
            .iter()
            .enumerate()
            .find(|(_, check)| check.name == name)
        else {
            return Err(Error::NotMayRun {
                name: name.to_owned(),
                names: self.check_names().join(", "),
            });
        };
        let span = tracing::info_span!(
            "try_check",
            task = self.task.id.0,
            attempt = self.attempt,
            effect = self.effect,
            check = check.name
        );
        let _entered = span.enter();
        let dir = state_dir.join(TRIES_DIR);
        std::fs::create_dir_all(&dir).map_err(|source| Error::Io {
            what: "create",
            path: dir.clone(),
            source,
        })?;
        let output = dir.join(format!(
            "t{}.a{}.e{}.c{index}.out",
            self.task.id, self.attempt, self.effect
        ));
        let started = clock.now();
        let judged = run_with_limit(check, &self.workspace, &output)?;
        let tried = Tried {
            check: check.name.clone(),
            output_tail: output_tail(&output)?,
            ms: u64::try_from(clock.now().duration_since(started).as_millis()).unwrap_or(0),
            judged,
        };
        tracing::info!(
            name: "check.tried",
            task = self.task.id.0,
            attempt = self.attempt,
            effect = self.effect,
            check = tried.check,
            verdict = match &tried.judged {
                Judged::Pass => "pass",
                Judged::Fail { .. } => "fail",
                Judged::NoVerdict { .. } => "no_verdict",
            },
            ms = tried.ms,
            "check.tried"
        );
        Ok(tried)
    }
}

fn run_with_limit(check: &RunCheck, dir: &Path, output: &Path) -> Result<Judged, Error> {
    let io = |what, path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Io { what, path, source }
    };
    let Some((program, args)) = check.command.split_first() else {
        return Ok(Judged::NoVerdict {
            why: String::from("could not run: the check has no command"),
        });
    };
    let stdout = File::create(output).map_err(io("write", output))?;
    let stderr = stdout.try_clone().map_err(io("write", output))?;
    let spawned = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .process_group(0)
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            return Ok(Judged::NoVerdict {
                why: format!("could not run: {program}: {error}"),
            });
        }
    };
    let limit = check.time_limit.unsigned_abs();
    let waited = child.wait_timeout(limit).map_err(io("wait for", dir))?;
    let (ended, timed_out) = match waited {
        Some(status) => (ended_of(status), false),
        None => {
            stop_group(&child).map_err(io("stop", dir))?;
            child.wait().map_err(io("wait for", dir))?;
            (Ended::Stopped, true)
        }
    };
    Ok(verdict_of(&ended, timed_out, check.time_limit))
}

fn stop_group(child: &std::process::Child) -> std::io::Result<()> {
    let group = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap_or(0))
        .ok_or_else(|| std::io::Error::other("the check has no process id"))?;
    rustix::process::kill_process_group(group, rustix::process::Signal::KILL)
        .map_err(std::io::Error::from)
}

fn ended_of(status: std::process::ExitStatus) -> Ended {
    match (status.code(), status.signal()) {
        (Some(code), _) => Ended::Exited { code },
        (None, Some(signal)) => Ended::Signaled { signal },
        (None, None) => Ended::Lost {
            why: format!("{status}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::{TOOLS_SERVER, all_served_tools, run_with_limit, served_name};
    use crate::check::{Judged, RunCheck};

    fn still_running(pid: &str) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit(')')
                .next()
                .is_some_and(|rest| !rest.trim_start().starts_with('Z'))
        })
    }

    #[test]
    fn a_check_past_its_time_limit_is_stopped_with_every_process_it_started() {
        let temp = tempfile::tempdir().unwrap();
        let pid_file = temp.path().join("child.pid");
        let check = RunCheck {
            name: String::from("slow"),
            command: vec![
                String::from("sh"),
                String::from("-c"),
                format!("sleep 120 & echo $! > {}; wait", pid_file.display()),
            ],
            time_limit: SignedDuration::from_secs(1),
            memory_max: None,
        };
        let judged = run_with_limit(&check, temp.path(), &temp.path().join("out")).unwrap();
        assert!(
            matches!(judged, Judged::NoVerdict { .. } | Judged::Fail { .. }),
            "{judged:?}"
        );
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let pid = pid.trim();
        let mut alive = still_running(pid);
        for _ in 0..50 {
            if !alive {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            alive = still_running(pid);
        }
        assert!(
            !alive,
            "the check's child {pid} outlived the check's time limit"
        );
    }

    #[test]
    fn a_served_tool_is_named_as_claude_code_names_an_mcp_servers_tool() {
        assert_eq!(TOOLS_SERVER, "wf");
        assert_eq!(served_name("submit"), "mcp__wf__submit");
        assert_eq!(all_served_tools(), "mcp__wf");
    }
}
