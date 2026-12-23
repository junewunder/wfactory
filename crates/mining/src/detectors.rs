use serde_json::Value;
use wf::report::shell::{InlineScript, Pipeline, Simple, normalize_code};
use wf::report::{BASH_TOOL, READ_TOOL, Step, read_path};

use crate::assignment::rereads;
use crate::calls::{Call, Calls};
use crate::friction::Kind;
use crate::jobs_directory;

#[derive(Debug)]
pub struct Detector {
    pub kind: Kind,
    pub detours: &'static [&'static str],
    pub reads_events: fn(Step) -> Vec<&'static str>,
    pub reads_tool: fn(&str) -> bool,
    pub finds: Finds,
}

#[derive(Debug)]
pub enum Finds {
    InEachCall(fn(&Calls, &Call) -> Vec<String>),
    BeforeFirstEdit {
        detour: &'static str,
        calls: for<'a> fn(&Calls, &[&'a Call]) -> Vec<&'a Call>,
    },
}

pub const ASSIGNMENT_REREAD: &str = "assignment-reread";

pub const DETECTORS: &[Detector] = &[
    Detector {
        kind: Kind::Command,
        detours: &[],
        reads_events: the_calls_of,
        reads_tool: is_bash,
        finds: Finds::InEachCall(commands),
    },
    Detector {
        kind: Kind::InlineScript,
        detours: &[],
        reads_events: the_calls_of,
        reads_tool: is_bash,
        finds: Finds::InEachCall(inline_scripts),
    },
    Detector {
        kind: Kind::Read,
        detours: &[],
        reads_events: the_calls_of,
        reads_tool: |tool| is_bash(tool) || tool == READ_TOOL,
        finds: Finds::InEachCall(reads),
    },
    Detector {
        kind: Kind::Request,
        detours: &[],
        reads_events: the_calls_of,
        reads_tool: |tool| {
            REQUESTS
                .iter()
                .any(|(name, _)| lane::served_name(name) == tool)
        },
        finds: Finds::InEachCall(requests),
    },
    Detector {
        kind: Kind::Detour,
        detours: &[ASSIGNMENT_REREAD],
        reads_events: the_calls_of,
        reads_tool: |tool| is_bash(tool) || tool == READ_TOOL,
        finds: Finds::BeforeFirstEdit {
            detour: ASSIGNMENT_REREAD,
            calls: rereads,
        },
    },
    Detector {
        kind: Kind::Detour,
        detours: &[jobs_directory::DETOUR],
        reads_events: the_calls_of,
        reads_tool: is_bash,
        finds: Finds::InEachCall(detours),
    },
];

const REQUESTS: [(&str, &str); 2] = [
    (lane::RUN_CHECK_TOOL, "check"),
    (lane::START_JOB_TOOL, "name"),
];

fn the_calls_of(step: Step) -> Vec<&'static str> {
    vec![step.tool_event(), step.ended_event()]
}

fn is_bash(tool: &str) -> bool {
    tool == BASH_TOOL
}

fn inline_script(pipeline: &Pipeline) -> Option<InlineScript> {
    pipeline.commands.iter().find_map(Simple::inline_script)
}

fn commands(_: &Calls, call: &Call) -> Vec<String> {
    call.pipelines_besides_submit
        .iter()
        .filter(|pipeline| inline_script(pipeline).is_none())
        .map(|pipeline| {
            pipeline
                .commands
                .iter()
                .map(Simple::shape)
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .collect()
}

fn inline_scripts(_: &Calls, call: &Call) -> Vec<String> {
    call.pipelines_besides_submit
        .iter()
        .filter_map(inline_script)
        .map(|script| {
            format!(
                "{}: {}",
                script.interpreter,
                normalize_code(&script.code, &script.interpreter)
            )
        })
        .collect()
}

fn reads(calls: &Calls, call: &Call) -> Vec<String> {
    let by_tool = (call.logged.tool == READ_TOOL)
        .then(|| read_path(&call.logged.input))
        .flatten();
    call.pipelines_besides_submit
        .iter()
        .flat_map(|pipeline| &pipeline.commands)
        .flat_map(Simple::reads)
        .chain(by_tool)
        .map(|path| calls.in_work_tree(call, &path))
        .collect()
}

fn detours(calls: &Calls, call: &Call) -> Vec<String> {
    jobs_directory::is_searched_by(calls, call)
        .then(|| String::from(jobs_directory::DETOUR))
        .into_iter()
        .collect()
}

fn requests(_: &Calls, call: &Call) -> Vec<String> {
    REQUESTS
        .iter()
        .find(|(tool, _)| lane::served_name(tool) == call.logged.tool)
        .and_then(|(tool, field)| {
            let args: Value = serde_json::from_str(&call.logged.input).ok()?;
            let asked_for = args[*field].as_str()?;
            Some(match args["target"].as_str() {
                Some(target) => format!("{tool} {asked_for} {target}"),
                None => format!("{tool} {asked_for}"),
            })
        })
        .into_iter()
        .collect()
}
