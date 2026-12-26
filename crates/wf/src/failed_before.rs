use std::path::PathBuf;

use lane::{
    BeforeAsk, BeforeRun, DEFAULT_CHECK_WAIT, FAILED_BEFORE_TOOL, FinishedCheck, MAX_CHECK_WAIT,
    OwnerScope, Repo, TreeAsked,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mcp::{Beside, Followed, HarnessTool, Place, Served, Server, names_to_offer};
use crate::tool_answer::Answer;

pub(crate) const TOOL: HarnessTool = HarnessTool {
    name: FAILED_BEFORE_TOOL,
    says: "Say which failures of a check that failed here were there before the change, without stashing anything.",
    lanes_sessions: false,
    owners_sessions: |owners| owners.has_whole_checks,
    waits: true,
    beside: Beside::CallsThatWait,
    place: |_| Place::AfterTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(_) => None,
        Served::Owner(owner) => {
            let compared = with_whole_checks_alone(&owner.scope);
            (!compared.may_run.is_empty()).then(|| tool(names_to_offer(&compared)))
        }
    },
    call: |server, arguments| server.failed_before(arguments),
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FailedBeforeArgs {
    check: String,
    #[serde(default)]
    wait_seconds: Option<u64>,
    #[serde(default)]
    restart: bool,
    #[serde(default)]
    directory: Option<PathBuf>,
}

fn with_whole_checks_alone(scope: &OwnerScope) -> OwnerScope {
    let whole = scope.may_run.iter().filter(|check| check.runs_whole());
    scope.clone().with_checks(whole.cloned())
}

fn tool(checks: Option<Vec<String>>) -> Value {
    let mut check = json!({"type": "string", "description": "The check that failed"});
    if let Some(checks) = checks {
        check["enum"] = json!(checks);
    }
    json!({
        "name": FAILED_BEFORE_TOOL,
        "description": "Say which failures of a check that failed here were there before the change, without stashing anything. It compares the names of the failures with those of the same check at the commit where this branch left the default branch. With no verdict kept there, it runs the check at that commit in a work tree of its own and removes the tree: this checkout, its index and its stash are not touched, so go on working meanwhile. If still running, call it again with the same check to keep waiting. Never poll with sleep in Bash.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "check": check,
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "How long to wait for the run before answering; 0 starts it and answers at once"
                },
                "restart": {
                    "type": "boolean",
                    "default": false,
                    "description": "Run the check at that commit again, even if a verdict is kept or a run is under way"
                },
                "directory": {
                    "type": "string",
                    "description": "The work tree the check failed in, if run_check was given one"
                }
            },
            "required": ["check"],
            "additionalProperties": false
        }
    })
}

impl Server<'_> {
    pub(crate) fn failed_before(&mut self, arguments: Value) -> Answer {
        if let Err(refused) = self.holds_no_unit(FAILED_BEFORE_TOOL) {
            return refused;
        }
        let Served::Owner(owner) = &self.session else {
            return Answer::refused(format!(
                "{FAILED_BEFORE_TOOL} is for a session with no unit"
            ));
        };
        let (scope, repo) = (owner.scope.clone(), owner.repo.clone());
        let shape = format!(
            "{FAILED_BEFORE_TOOL} takes check, one of: {}; wait_seconds, from 0 to {}; restart, true or false; and directory, a work tree",
            with_whole_checks_alone(&scope).check_names().join(", "),
            MAX_CHECK_WAIT.as_secs()
        );
        let args: FailedBeforeArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let wait = match crate::owner_take::waited(args.wait_seconds, &shape) {
            Ok(wait) => wait,
            Err(text) => return Answer::refused(text),
        };
        let (scope, tree) = match scope.in_the_tree(&self.state_dir, args.directory.as_deref()) {
            Ok(asked) => asked,
            Err(error) => return Answer::refused(error.to_string()),
        };
        let ask = BeforeAsk {
            check: args.check,
            wait,
            restart: args.restart,
        };
        let ran = self.lending_what_it_follows(|server, followed| {
            let Followed {
                checks,
                copies,
                unanswered,
            } = followed;
            server.reading_reviews(|server, reader| {
                scope.run_before_the_change(
                    &mut server.runner(),
                    &repo,
                    &ask,
                    (&*checks, copies, unanswered),
                    reader,
                )
            })
        });
        match ran {
            Ok(ran) => {
                if let BeforeRun::Running { check, job, .. } = &ran {
                    self.remember_started(&format!("{FAILED_BEFORE_TOOL} {check}"), *job);
                }
                let directory = tree.in_place_of.as_ref().map(|_| tree.tree.as_path());
                Answer::ok(ran.in_words(directory))
            }
            Err(error) => Answer::refused(error.to_string()),
        }
    }

    pub(crate) fn earlier_verdicts_words<'f>(
        &mut self,
        scope: &OwnerScope,
        repo: &Repo,
        tree: &TreeAsked,
        ended: impl IntoIterator<Item = &'f FinishedCheck>,
    ) -> String {
        let directory = tree.in_place_of.as_ref().map(|_| tree.tree.as_path());
        ended
            .into_iter()
            .flat_map(|finished| {
                let since = scope.since_its_pass(&mut self.store, repo, finished);
                let before = scope.failed_before(&mut self.store, repo, finished);
                [
                    since.map(|since| since.in_words()),
                    before.map(|before| before.in_words(directory)),
                ]
            })
            .flatten()
            .map(|words| format!("\n\n{words}"))
            .collect()
    }
}
