use lane::{DEFAULT_CHECK_WAIT, MAX_CHECK_WAIT, OwnerScope, RUN_CHECK_TOOL, RunAsk, SessionScope};
use serde::Deserialize;
use serde_json::{Value, json};

use super::harness_tool::{HarnessTool, Place};
use super::start_job::listed_runs;
use super::{NEEDS_A_UNIT, Served, Server};
use crate::tool_answer::Answer;

pub(super) const TOOL: HarnessTool = HarnessTool {
    name: RUN_CHECK_TOOL,
    says: "Run a named check for the unit.",
    lanes_sessions: true,
    owners_sessions: |owners| owners.takes_units || owners.has_checks,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(scope) => (!scope.ask.may_run.is_empty()).then(|| lanes_run_check_tool(scope)),
        Served::Owner(owner) if owner.taking.is_some() => Some(taking_run_check_tool(&owner.scope)),
        Served::Owner(owner) => {
            (!owner.scope.may_run.is_empty()).then(|| owners_run_check_tool(&owner.scope))
        }
    },
    call: |server, arguments| server.run_check(arguments),
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunCheckArgs {
    check: String,
    #[serde(default)]
    wait_seconds: Option<u64>,
    #[serde(default)]
    restart: bool,
}

impl Server<'_> {
    fn run_check(&mut self, arguments: Value) -> Answer {
        if let Served::Owner(owner) = &self.session
            && !owner.scope.may_run.is_empty()
        {
            match self.hold() {
                Ok(None) => return self.run_owner_check(arguments),
                Ok(Some(_)) => {}
                Err(text) => return Answer::refused(text),
            }
        }
        let scope = match self.unit_scope() {
            Ok(scope) => scope,
            Err(text) => return Answer::refused(format!("run_check {text}")),
        };
        let ask = match run_ask(arguments, &scope.check_names()) {
            Ok(ask) => ask,
            Err(text) => return Answer::refused(text),
        };
        let mut unanswered = std::mem::take(&mut self.unanswered);
        let ran = scope.run_check(&mut self.runner(), &ask, &mut unanswered);
        self.unanswered = unanswered;
        match ran {
            Ok(run) => {
                if let lane::CheckRun::Ended(finished) = &run {
                    self.session_heard_the_end_of(finished.job);
                }
                Answer::ok(run.in_words())
            }
            Err(error) => Answer::refused(error.to_string()),
        }
    }

    fn run_owner_check(&mut self, arguments: Value) -> Answer {
        let Served::Owner(owner) = &mut self.session else {
            return Answer::refused(format!("run_check {NEEDS_A_UNIT}"));
        };
        let scope = owner.scope.clone();
        let takes_units = owner.taking.is_some();
        let names = scope.check_names();
        let ask = match run_ask(arguments, &names) {
            Ok(ask) => ask,
            Err(text) => return Answer::refused(text),
        };
        if takes_units && !names.contains(&ask.check.as_str()) {
            return Answer::refused(format!(
                "with no unit, run_check's check is one of: {}. The check {:?} {}",
                names.join(", "),
                ask.check,
                self.no_unit_words()
            ));
        }
        let mut checks = std::mem::take(&mut owner.checks);
        let mut unanswered = std::mem::take(&mut self.unanswered);
        let ran = scope.run_check(&mut self.runner(), &ask, &mut checks, &mut unanswered);
        self.unanswered = unanswered;
        if let Served::Owner(owner) = &mut self.session {
            owner.checks = checks;
        }
        match ran {
            Ok(run) => {
                match &run {
                    lane::OwnerCheckRun::Running { check, job, .. } => {
                        self.remember_started(check, *job);
                    }
                    lane::OwnerCheckRun::Ended(finished) => {
                        self.session_heard_the_end_of(finished.job);
                    }
                    _ => {}
                }
                Answer::ok(run.in_words())
            }
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}

fn run_ask(arguments: Value, names: &[&str]) -> Result<RunAsk, String> {
    let shape = format!(
        "run_check takes check, one of: {}; wait_seconds, from 0 to {}; and restart, true or false",
        names.join(", "),
        MAX_CHECK_WAIT.as_secs()
    );
    let args: RunCheckArgs =
        serde_json::from_value(arguments).map_err(|error| format!("{shape}: {error}"))?;
    Ok(RunAsk {
        check: args.check,
        wait: crate::owner_take::waited(args.wait_seconds, &shape)?,
        restart: args.restart,
    })
}

fn unit_checks_words(checks: &str) -> String {
    format!(
        "Run a named check for the unit. {checks} If still running, call run_check again with the same check to keep waiting. Another call after a verdict starts a new run, unless the check already passed on the files as they stand, for any unit or in a session with none: then nothing starts and the answer names that run. Use the returned job's output path for earlier diagnostics. The answer says whether the gate can reuse the pass. Never poll with sleep in Bash."
    )
}

fn owner_checks_words(scope: &OwnerScope) -> String {
    let runs: Vec<lane::Run> = scope
        .may_run
        .iter()
        .map(|check| lane::Run::from(&check.run))
        .collect();
    format!(
        "Checks: {}. Each runs as a job of its own under its time limit, is stopped when this session ends, and answers passed, failed or no verdict. If still running, call run_check again with the same check to keep waiting. Another call after a verdict starts a new run, unless the latest pass or fail of the check on the files as they stand, uncommitted ones included and ignored ones left out, by any session or unit, is a pass: then nothing starts and the answer names that run. Never poll with sleep in Bash.",
        listed_runs(&runs)
    )
}

fn run_check_tool(description: &str, names: Option<Vec<&str>>) -> Value {
    let mut check = json!({"type": "string", "description": "Which check to run"});
    if let Some(names) = names {
        check["enum"] = json!(names);
    }
    json!({
        "name": RUN_CHECK_TOOL,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "check": check,
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "How long to wait for the check before answering; 0 starts it and answers at once"
                },
                "restart": {
                    "type": "boolean",
                    "default": false,
                    "description": "Stop an in-flight check and start over, for example after editing while it ran, or run a check again that already passed on these files. Leave false to keep waiting"
                }
            },
            "required": ["check"],
            "additionalProperties": false
        }
    })
}

fn lanes_run_check_tool(scope: &SessionScope) -> Value {
    let checks = &scope.ask.may_run;
    let listed: Vec<String> = checks
        .iter()
        .map(|check| {
            let builds = check
                .keyed
                .as_ref()
                .map(lane::Keyed::used_names)
                .unwrap_or_default();
            let uses = if builds.is_empty() {
                String::new()
            } else {
                format!(
                    ", using the builds {}, which are built first where missing and kept for the gate",
                    builds.join(", ")
                )
            };
            format!(
                "{}: `{}`, limit {:#}{uses}",
                check.name,
                lane::shell_join(&check.command),
                check.time_limit
            )
        })
        .collect();
    run_check_tool(
        &unit_checks_words(&format!("Checks: {}.", listed.join("; "))),
        Some(scope.check_names()),
    )
}

fn owners_run_check_tool(scope: &OwnerScope) -> Value {
    run_check_tool(
        &format!(
            "Run a named check on this checkout as it stands. {}",
            owner_checks_words(scope)
        ),
        Some(scope.check_names()),
    )
}

fn taking_run_check_tool(scope: &OwnerScope) -> Value {
    let own_checks = match scope.may_run.as_slice() {
        [] => String::new(),
        _ => format!(
            " While this session holds no unit, it runs a check on this checkout as it stands. {}",
            owner_checks_words(scope)
        ),
    };
    run_check_tool(
        &format!(
            "{}{own_checks}",
            unit_checks_words("Use the check name from the prompt after take.")
        ),
        None,
    )
}
