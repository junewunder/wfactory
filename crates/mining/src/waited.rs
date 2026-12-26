use std::collections::BTreeSet;

use wf::report::BASH_TOOL;
use wf::report::shell::{Pipeline, Simple, Variables, everything_ran};

use crate::call_failures::commands_that_failed;
use crate::calls::{Call, Calls};
use crate::detectors::reads;
use crate::everyday::{is_everyday, is_everyday_command};
use crate::friction::Kind;
use crate::offered_commands::OFFERED_COMMAND_IN_SHELL;
use crate::script_work::work_of;
use crate::sleep_poll;

const PASS_THE_TIME: [&str; 2] = ["sleep", "wait"];
const MOVES: &str = "cd";

pub(crate) fn waited_for_it_alone(kind: Kind, shape: &str, calls: &Calls, call: &Call) -> bool {
    if call.logged.tool != BASH_TOOL {
        return true;
    }
    if call.input_was_cut {
        return false;
    }
    let pipelines = &call.pipelines_besides_submit;
    let ran = besides_the_everyday(pipelines);
    if kind == Kind::Detour && shape == sleep_poll::DETOUR {
        return ran.is_empty();
    }
    let slept = everything_ran(pipelines, Variables::new())
        .iter()
        .any(|ran| PASS_THE_TIME.contains(&ran.program.as_str()));
    let is_it = match kind {
        Kind::Command | Kind::InlineScript => ran.len() == 1 && ran.contains(shape),
        Kind::Read => {
            let read: BTreeSet<String> = reads(calls, call).into_iter().collect();
            ran.is_empty() && read.len() == 1
        }
        Kind::CallFailure => ran.is_empty() || (ran.len() == 1 && no_everyday_one_failed(call)),
        Kind::Detour if shape == OFFERED_COMMAND_IN_SHELL => ran.len() <= 1,
        _ => ran.is_empty(),
    };
    is_it && !slept
}

fn no_everyday_one_failed(call: &Call) -> bool {
    commands_that_failed(&call.logged.input)
        .iter()
        .filter(|ran| ran.program != MOVES)
        .all(|ran| !is_everyday_command(&format!("{} {}", ran.program, ran.args.join(" "))))
}

fn besides_the_everyday(pipelines: &[Pipeline]) -> BTreeSet<String> {
    let mut ran = BTreeSet::new();
    for pipeline in pipelines {
        let commands = &pipeline.commands;
        for command in commands {
            ran.extend(besides_the_everyday(&command.substitutions()));
        }
        let scripts: Vec<String> = commands
            .iter()
            .filter_map(|command| Some((command.inline_script()?, command.writes_file(None))))
            .flat_map(|(script, changes_files)| work_of(&script, changes_files))
            .collect();
        let shapes = commands
            .iter()
            .filter(|command| command.inline_script().is_none() && !command.only_sets_variables())
            .map(Simple::shape);
        if scripts.is_empty() {
            let whole = shapes.collect::<Vec<_>>().join(" | ");
            ran.extend(Some(whole).filter(|shape| !is_everyday(Kind::Command, shape)));
        } else {
            ran.extend(shapes.filter(|shape| !is_everyday(Kind::Command, shape)));
            ran.extend(
                scripts
                    .into_iter()
                    .filter(|work| !is_everyday(Kind::InlineScript, work)),
            );
        }
    }
    ran
}
