use std::collections::BTreeMap;

use serde_json::Value;
use wf::report::shell::{InlineScript, Pipeline, Simple, normalize_code};
use wf::report::{READ_TOOL, read_path};

use crate::calls::{Call, Calls};
use crate::friction::{Friction, Kind};

pub type Detector = fn(&Calls) -> Vec<Friction>;

pub const DETECTORS: &[Detector] = &[commands, inline_scripts, reads, requests];

fn recurring(calls: &Calls, kind: Kind, shapes_of: impl Fn(&Call) -> Vec<String>) -> Vec<Friction> {
    let mut by_shape: BTreeMap<String, Vec<&Call>> = BTreeMap::new();
    for call in &calls.calls {
        let mut shapes = shapes_of(call);
        shapes.sort();
        shapes.dedup();
        for shape in shapes {
            by_shape.entry(shape).or_default().push(call);
        }
    }
    let examined = calls.sessions();
    by_shape
        .into_iter()
        .filter(|(_, behind)| behind.len() > 1)
        .map(|(shape, behind)| Friction::new(kind, shape, &behind, examined, &calls.unit_titles))
        .collect()
}

fn inline_script(pipeline: &Pipeline) -> Option<InlineScript> {
    pipeline.commands.iter().find_map(Simple::inline_script)
}

fn commands(calls: &Calls) -> Vec<Friction> {
    recurring(calls, Kind::Command, |call| {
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
    })
}

fn inline_scripts(calls: &Calls) -> Vec<Friction> {
    recurring(calls, Kind::InlineScript, |call| {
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
    })
}

fn reads(calls: &Calls) -> Vec<Friction> {
    recurring(calls, Kind::Read, |call| {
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
    })
}

fn requests(calls: &Calls) -> Vec<Friction> {
    let served = [
        (lane::RUN_CHECK_TOOL, "check"),
        (lane::START_JOB_TOOL, "name"),
    ]
    .map(|(tool, field)| (lane::served_name(tool), tool, field));
    recurring(calls, Kind::Request, |call| {
        served
            .iter()
            .find(|(name, _, _)| *name == call.logged.tool)
            .and_then(|(_, tool, field)| {
                let args: Value = serde_json::from_str(&call.logged.input).ok()?;
                let asked_for = args[*field].as_str()?;
                Some(match args["target"].as_str() {
                    Some(target) => format!("{tool} {asked_for} {target}"),
                    None => format!("{tool} {asked_for}"),
                })
            })
            .into_iter()
            .collect()
    })
}
