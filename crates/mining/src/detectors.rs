use serde_json::Value;
use wf::report::shell::{InlineScript, Pipeline, Simple, normalize_code};
use wf::report::{BASH_TOOL, READ_TOOL, Step, read_path};

use crate::calls::{Call, Calls};
use crate::friction::Kind;
use crate::jobs_directory;
use crate::sleep_poll;

#[derive(Clone, Copy)]
pub struct InOrder<'a> {
    pub call: &'a Call,
    pub next: Option<&'a Call>,
}

pub struct Detector {
    pub kind: Kind,
    pub reads_events: fn(Step) -> Vec<&'static str>,
    pub reads_tool: fn(&str) -> bool,
    pub shapes_of: fn(&Calls, InOrder<'_>) -> Vec<String>,
}

pub const DETECTORS: &[Detector] = &[
    Detector {
        kind: Kind::Command,
        reads_events: the_calls_of,
        reads_tool: is_bash,
        shapes_of: commands,
    },
    Detector {
        kind: Kind::InlineScript,
        reads_events: the_calls_of,
        reads_tool: is_bash,
        shapes_of: inline_scripts,
    },
    Detector {
        kind: Kind::Read,
        reads_events: the_calls_of,
        reads_tool: |tool| is_bash(tool) || tool == READ_TOOL,
        shapes_of: reads,
    },
    Detector {
        kind: Kind::Request,
        reads_events: the_calls_of,
        reads_tool: |tool| {
            REQUESTS
                .iter()
                .any(|(name, _)| lane::served_name(name) == tool)
        },
        shapes_of: requests,
    },
    Detector {
        kind: Kind::Detour,
        reads_events: the_calls_of,
        reads_tool: |tool| is_bash(tool) || tool == READ_TOOL,
        shapes_of: detours,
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

fn commands(_: &Calls, InOrder { call, .. }: InOrder<'_>) -> Vec<String> {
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

fn inline_scripts(_: &Calls, InOrder { call, .. }: InOrder<'_>) -> Vec<String> {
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

fn reads(calls: &Calls, InOrder { call, .. }: InOrder<'_>) -> Vec<String> {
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

fn detours(calls: &Calls, InOrder { call, next }: InOrder<'_>) -> Vec<String> {
    let searches = jobs_directory::is_searched_by(calls, call).then_some(jobs_directory::DETOUR);
    let polls = sleep_poll::is_loop(calls, call, next).then_some(sleep_poll::DETOUR);
    searches
        .into_iter()
        .chain(polls)
        .map(String::from)
        .collect()
}

fn requests(_: &Calls, InOrder { call, .. }: InOrder<'_>) -> Vec<String> {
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
