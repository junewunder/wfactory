use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use wf::report::READ_TOOL;
use wf::report::shell::{Ran, everything_ran};

use crate::calls::{Call, Calls};

pub(crate) const NAME: &str = "sleep-poll";
pub(crate) const TITLE: &str = "sleep in the shell, then look at a job or check";

const LOOKING_TOOLS: [&str; 2] = [lane::RUN_CHECK_TOOL, lane::JOB_TOOL];
const LOOKING_JOB_COMMANDS: [&str; 5] = ["list", "show", "observe", "wait", "room"];
const ASKS_A_SERVER: [&str; 2] = ["curl", "wget"];
const ONLY_PRINTS: [&str; 2] = ["echo", "printf"];
const GREP_TOOL: &str = "Grep";

pub(crate) fn is_loop(calls: &Calls, call: &Call, next: Option<&Call>) -> bool {
    let ran = everything_ran(&call.pipelines_besides_submit);
    let runs = |programs: &[&str]| {
        ran.iter()
            .any(|command| programs.contains(&command.program.as_str()))
    };
    runs(&["sleep"])
        && (looks(calls, call)
            || (!runs(&ASKS_A_SERVER) && next.is_some_and(|next| looks(calls, next))))
}

fn looks(calls: &Calls, call: &Call) -> bool {
    let tool = call.logged.tool.as_str();
    LOOKING_TOOLS
        .iter()
        .any(|looking| lane::served_name(looking) == tool)
        || path_looked_at(call).is_some_and(|path| is_job_output(calls, call, &path))
        || everything_ran(&call.pipelines_besides_submit)
            .iter()
            .any(|command| {
                is_job_command(command)
                    || (!ONLY_PRINTS.contains(&command.program.as_str())
                        && command
                            .args
                            .iter()
                            .chain(&command.read_from)
                            .any(|path| is_job_output(calls, call, path)))
            })
}

fn path_looked_at(call: &Call) -> Option<String> {
    match call.logged.tool.as_str() {
        READ_TOOL => wf::report::read_path(&call.logged.input),
        GREP_TOOL => {
            let asked: Value = serde_json::from_str(&call.logged.input).ok()?;
            asked["path"].as_str().map(String::from)
        }
        _ => None,
    }
}

fn is_job_command(command: &Ran) -> bool {
    let args = match command.args.iter().position(|arg| arg == "--") {
        Some(end) if command.program == "cargo" => &command.args[end + 1..],
        _ => command.args.as_slice(),
    };
    let Some(job) = args.iter().position(|arg| arg == "job") else {
        return false;
    };
    let is_flag = |arg: &String| arg.starts_with('-');
    let only_flags_before =
        (0..job).all(|at| is_flag(&args[at]) || (at > 0 && is_flag(&args[at - 1])));
    only_flags_before
        && !ONLY_PRINTS.contains(&command.program.as_str())
        && args[job + 1..]
            .iter()
            .find(|arg| !is_flag(arg))
            .is_some_and(|asked| LOOKING_JOB_COMMANDS.contains(&asked.as_str()))
}

fn is_job_output(calls: &Calls, call: &Call, path: &str) -> bool {
    let path = Path::new(path);
    let named_as_one = path.extension().is_some_and(|extension| extension == "out")
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|directory| directory == lane::JOBS_DIR);
    let in_jobs_dir = || {
        let full = match calls.directory_of(call) {
            Some(directory) => directory.join(path),
            None => path.to_path_buf(),
        };
        calls
            .jobs_dir
            .as_ref()
            .is_some_and(|jobs| without_dots(&full).starts_with(jobs))
    };
    named_as_one || in_jobs_dir()
}

fn without_dots(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}
