use std::path::{Path, PathBuf};

use serde_json::Value;
use wf::report::READ_TOOL;
use wf::report::shell::{Ran, everything_ran};

use crate::calls::{Call, Calls};
use crate::jobs_directory::{jobs_directory_of, may_start_in, places_from};

pub(crate) const DETOUR: &str = "sleep-poll";
pub(crate) const TITLE: &str = "sleep in the shell, then look at a job or check";

const LOOKING_TOOLS: [&str; 2] = [lane::RUN_CHECK_TOOL, lane::JOB_TOOL];
const LOOKING_JOB_COMMANDS: [&str; 5] = ["list", "show", "observe", "wait", "room"];
const ASKS_A_SERVER: [&str; 2] = ["curl", "wget"];
const ONLY_PRINTS: [&str; 2] = ["echo", "printf"];
const CHANGES_DIRECTORY: [&str; 2] = ["cd", "pushd"];
const GREP_TOOL: &str = "Grep";

pub(crate) fn is_loop(calls: &Calls, call: &Call, next: Option<&Call>) -> bool {
    let ran = ran_by(calls, call);
    let runs = |programs: &[&str]| {
        ran.iter()
            .any(|command| programs.contains(&command.program.as_str()))
    };
    runs(&["sleep"])
        && (looks(calls, call)
            || (!runs(&ASKS_A_SERVER) && next.is_some_and(|next| looks(calls, next))))
}

fn ran_by(calls: &Calls, call: &Call) -> Vec<Ran> {
    everything_ran(
        &call.pipelines_besides_submit,
        calls.variables_given_to_the_shell(),
    )
}

fn looks(calls: &Calls, call: &Call) -> bool {
    let tool = call.logged.tool.as_str();
    let may_be_in = may_start_in(calls, call);
    LOOKING_TOOLS
        .iter()
        .any(|looking| lane::served_name(looking) == tool)
        || path_looked_at(call).is_some_and(|path| is_job_output(calls, &may_be_in, &path))
        || shell_looks(calls, may_be_in, &ran_by(calls, call))
}

fn shell_looks(calls: &Calls, mut may_be_in: Vec<PathBuf>, ran: &[Ran]) -> bool {
    ran.iter().any(|command| {
        let names_job_output = !ONLY_PRINTS.contains(&command.program.as_str())
            && command
                .args
                .iter()
                .chain(&command.read_from)
                .any(|path| is_job_output(calls, &may_be_in, path));
        if CHANGES_DIRECTORY.contains(&command.program.as_str())
            && let Some(target) = command.args.iter().find(|arg| !arg.starts_with('-'))
        {
            may_be_in = places(calls, &may_be_in, target);
        }
        is_job_command(command) || names_job_output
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

fn is_job_output(calls: &Calls, may_be_in: &[PathBuf], path: &str) -> bool {
    let written = Path::new(path);
    let named_as_one = written
        .extension()
        .is_some_and(|extension| extension == "out")
        && written
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|directory| directory == lane::JOBS_DIR);
    let jobs_directory = jobs_directory_of(calls);
    named_as_one
        || places(calls, may_be_in, path)
            .iter()
            .any(|place| place.starts_with(&jobs_directory))
}

fn places(calls: &Calls, may_be_in: &[PathBuf], path: &str) -> Vec<PathBuf> {
    let written = Path::new(path);
    match (written.strip_prefix("~"), &calls.home) {
        (Ok(below), Some(home)) => places_from(may_be_in, &home.join(below)),
        _ => places_from(may_be_in, written),
    }
}
