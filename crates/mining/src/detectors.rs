use serde_json::Value;
use wf::report::shell::{Pipeline, Ran, Simple, everything_ran};
use wf::report::{BASH_TOOL, GREP_TOOL, READ_TOOL, Step, read_path};

use crate::assignment::rereads;
use crate::call_failures;
use crate::calls::{Call, Calls};
use crate::friction::Kind;
use crate::jobs_directory;
use crate::offered_commands;
use crate::script_work::work_of;
use crate::sleep_poll;
use crate::state_lookups::{self, STATE_LOOKUP};

#[derive(Debug)]
pub struct Detector {
    pub kind: Kind,
    pub detours: &'static [&'static str],
    pub reads_events: fn(Step) -> Vec<&'static str>,
    pub reads_tool: fn(&str) -> bool,
    pub reads_offer: bool,
    pub reads_results: bool,
    pub finds: Finds,
    pub sessions_do: &'static str,
}

#[derive(Debug)]
pub enum Finds {
    InEachCall(fn(&Calls, &Call) -> Vec<String>),
    InEachCallBesideTheNext {
        detour: &'static str,
        is_taken: fn(&Calls, &Call, Option<&Call>) -> bool,
    },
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
        reads_offer: false,
        reads_results: false,
        finds: Finds::InEachCall(commands),
        sessions_do: "run the same shell command by hand",
    },
    Detector {
        kind: Kind::InlineScript,
        detours: &[],
        reads_events: the_calls_of,
        reads_tool: is_bash,
        reads_offer: false,
        reads_results: false,
        finds: Finds::InEachCall(inline_scripts),
        sessions_do: "write another inline script for the same work",
    },
    Detector {
        kind: Kind::Read,
        detours: &[],
        reads_events: the_calls_of,
        reads_tool: |tool| is_bash(tool) || tool == READ_TOOL,
        reads_offer: false,
        reads_results: false,
        finds: Finds::InEachCall(reads),
        sessions_do: "read the same file",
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
        reads_offer: false,
        reads_results: false,
        finds: Finds::InEachCall(requests),
        sessions_do: "ask for the same check or job",
    },
    Detector {
        kind: Kind::Detour,
        detours: &[ASSIGNMENT_REREAD],
        reads_events: the_calls_of,
        reads_tool: |tool| is_bash(tool) || tool == READ_TOOL,
        reads_offer: false,
        reads_results: false,
        finds: Finds::BeforeFirstEdit {
            detour: ASSIGNMENT_REREAD,
            calls: rereads,
        },
        sessions_do: "fetch their assignment again before their first edit",
    },
    Detector {
        kind: Kind::Detour,
        detours: &[STATE_LOOKUP],
        reads_events: the_calls_of,
        reads_tool: state_lookups::reads_tool,
        reads_offer: false,
        reads_results: false,
        finds: Finds::BeforeFirstEdit {
            detour: STATE_LOOKUP,
            calls: state_lookups::calls_that_look,
        },
        sessions_do: "look up the state of the repository, the tracker or the machine before their first edit",
    },
    Detector {
        kind: Kind::Detour,
        detours: &[jobs_directory::DETOUR],
        reads_events: the_calls_of,
        reads_tool: is_bash,
        reads_offer: false,
        reads_results: false,
        finds: Finds::InEachCall(jobs_directory_searches),
        sessions_do: "search the directory that holds the output of every job",
    },
    Detector {
        kind: Kind::Detour,
        detours: &[sleep_poll::DETOUR],
        reads_events: the_calls_of,
        reads_tool: |tool| is_bash(tool) || tool == READ_TOOL || tool == GREP_TOOL,
        reads_offer: false,
        reads_results: false,
        finds: Finds::InEachCallBesideTheNext {
            detour: sleep_poll::DETOUR,
            is_taken: sleep_poll::is_loop,
        },
        sessions_do: "sleep in the shell and then look at a job or check",
    },
    Detector {
        kind: Kind::Detour,
        detours: &[offered_commands::OFFERED_COMMAND_IN_SHELL],
        reads_events: the_calls_of,
        reads_tool: is_bash,
        reads_offer: true,
        reads_results: false,
        finds: Finds::InEachCall(offered_commands::detours),
        sessions_do: "run a check or job they were offered in the shell instead",
    },
    Detector {
        kind: Kind::CallFailure,
        detours: &[],
        reads_events: the_calls_of,
        reads_tool: |_| false,
        reads_offer: false,
        reads_results: true,
        finds: Finds::InEachCall(call_failures::shapes),
        sessions_do: "run into the same failed call",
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

fn holds_a_script(pipeline: &Pipeline) -> bool {
    pipeline
        .commands
        .iter()
        .any(|command| command.inline_script().is_some())
}

fn only_sets_variables(pipeline: &Pipeline) -> bool {
    pipeline.commands.iter().all(Simple::only_sets_variables)
}

fn commands(_: &Calls, call: &Call) -> Vec<String> {
    commands_shaped(call, Simple::shape)
}

pub(crate) fn commands_shaped(call: &Call, shape: fn(&Simple) -> String) -> Vec<String> {
    call.pipelines_besides_submit
        .iter()
        .filter(|pipeline| !holds_a_script(pipeline) && !only_sets_variables(pipeline))
        .map(|pipeline| {
            pipeline
                .commands
                .iter()
                .map(shape)
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .collect()
}

pub(crate) fn inline_scripts(_: &Calls, call: &Call) -> Vec<String> {
    call.pipelines_besides_submit
        .iter()
        .flat_map(|pipeline| &pipeline.commands)
        .filter_map(|command| Some((command.inline_script()?, command.writes_file(None))))
        .flat_map(|(script, changes_files)| work_of(&script, changes_files))
        .collect()
}

pub(crate) fn reads(calls: &Calls, call: &Call) -> Vec<String> {
    let by_tool = (call.logged.tool == READ_TOOL)
        .then(|| read_path(&call.logged.input))
        .flatten();
    everything_ran(
        &call.pipelines_besides_submit,
        calls.variables_given_to_the_shell(),
    )
    .iter()
    .flat_map(Ran::reads)
    .chain(by_tool)
    .map(|path| calls.in_work_tree(call, &path))
    .collect()
}

fn jobs_directory_searches(calls: &Calls, call: &Call) -> Vec<String> {
    jobs_directory::is_searched_by(calls, call)
        .then(|| String::from(jobs_directory::DETOUR))
        .into_iter()
        .collect()
}

pub(crate) struct Requested {
    pub tool: &'static str,
    pub name: String,
    pub target: Option<String>,
}

pub(crate) fn requested(call: &Call) -> Option<Requested> {
    let (tool, field) = REQUESTS
        .iter()
        .find(|(tool, _)| lane::served_name(tool) == call.logged.tool)?;
    let args: Value = serde_json::from_str(&call.logged.input).ok()?;
    Some(Requested {
        tool,
        name: args[*field].as_str()?.to_owned(),
        target: args["target"].as_str().map(String::from),
    })
}

fn requests(_: &Calls, call: &Call) -> Vec<String> {
    requested(call)
        .map(|Requested { tool, name, target }| match target {
            Some(target) => format!("{tool} {name} {target}"),
            None => format!("{tool} {name}"),
        })
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use lane::IssueRef;
    use shell_cases::{FILE, RUN, SHELL_CASES};
    use wf::report::{LoggedCall, SessionKey, Step};

    use super::*;
    use crate::calls::{Session, StateLog, call_of};
    use crate::offers::{NamedCommand, Offered};

    const SESSION: Session = Session {
        key: SessionKey::OfUnit {
            unit: 1,
            attempt: 1,
            job: None,
        },
        step: Step::Session,
        run: 0,
    };
    const OFFERED: &str = "just gate";

    fn calls() -> (tempfile::TempDir, Calls) {
        let state = tempfile::tempdir().unwrap();
        wf::add_unit(state.path(), "one", "", "fix").unwrap();
        let (layer, guard) = logdb::open(
            &wf::log_path(state.path()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        test_log::captured_by(layer, || {});
        drop(guard);
        let mut calls = StateLog::open(state.path())
            .unwrap()
            .calls(None, &[])
            .unwrap();
        let issue = IssueRef {
            repo: String::from("o/r"),
            number: 7,
        };
        calls.unit_issues.insert(1, issue);
        let gate = NamedCommand {
            name: String::from("gate"),
            command: OFFERED.split(' ').map(str::to_owned).collect(),
        };
        let offered = Offered {
            checks: vec![gate],
            jobs: Vec::new(),
            inputs: Vec::new(),
        };
        calls.offers.insert(SESSION, offered);
        (state, calls)
    }

    fn called(tool: &str, input: &str) -> Call {
        let logged = LoggedCall {
            event: None,
            at_micros: None,
            session: SESSION.key,
            step: SESSION.step,
            n: 0,
            tool: tool.to_owned(),
            input: input.to_owned(),
            cwd: None,
        };
        call_of(SESSION, &logged, None)
    }

    #[test]
    fn each_shell_case_reads_the_file_it_shows() {
        let (_state, calls) = calls();
        for case in SHELL_CASES {
            let asked = case.asked_of(&format!("tail {FILE}"), FILE);
            let found = reads(&calls, &called(BASH_TOOL, &asked.command));
            assert_eq!(
                found.iter().any(|path| path == FILE),
                asked.runs_it || asked.reads_it,
                "{}",
                asked.command
            );
        }
    }

    #[test]
    fn each_shell_case_looks_at_a_job_when_it_opens_its_output() {
        let (_state, calls) = calls();
        for case in SHELL_CASES {
            let asked = case.asked_of(&format!("tail {FILE}"), FILE);
            let polls =
                |command: &str| sleep_poll::is_loop(&calls, &called(BASH_TOOL, command), None);
            let after_a_sleep = format!("sleep 1\n{}", asked.command);
            assert_eq!(polls(&after_a_sleep), asked.opens_it(), "{after_a_sleep}");
            assert!(!polls(&asked.command), "{}", asked.command);
        }
    }

    #[test]
    fn each_shell_case_searches_the_jobs_directory_when_it_opens_every_output() {
        let (_state, calls) = calls();
        let every_output = calls.state_dir.join(lane::JOBS_DIR).join("*.out");
        let every_output = every_output.display().to_string();
        for case in SHELL_CASES {
            let asked = case.asked_of(&format!("tail {every_output}"), &every_output);
            assert_eq!(
                jobs_directory::is_searched_by(&calls, &called(BASH_TOOL, &asked.command)),
                asked.opens_it(),
                "{}",
                asked.command
            );
        }
    }

    #[test]
    fn each_shell_case_fetches_the_assignment_when_it_opens_it_or_views_the_issue() {
        let (_state, calls) = calls();
        let first = called(&lane::served_name(lane::READ_INPUTS_TOOL), "{}");
        let gathered = format!("{}/assignment.json", lane::GATHERED_DIR);
        for case in SHELL_CASES {
            let asked = case.asked_of(RUN, &gathered);
            let call = called(BASH_TOOL, &asked.command);
            assert_eq!(
                rereads(&calls, &[&first, &call]).len(),
                usize::from(asked.opens_it()),
                "{}",
                asked.command
            );
        }
    }

    #[test]
    fn each_shell_case_runs_an_offered_command_where_it_runs_it() {
        let (_state, calls) = calls();
        for case in SHELL_CASES {
            let asked = case.asked_of(OFFERED, FILE);
            let found = offered_commands::detours(&calls, &called(BASH_TOOL, &asked.command));
            assert_eq!(!found.is_empty(), asked.runs_it, "{}", asked.command);
        }
    }
}
