use lane::{NEEDED_CHECKS_TOOL, NeededChecks};
use serde_json::{Value, json};

use crate::mcp::{Served, Server};
use crate::output::Render;
use crate::tool_answer::Answer;

impl Render for NeededChecks {
    fn human(&self) -> String {
        self.in_words()
    }
}

pub fn tool() -> Value {
    json!({
        "name": NEEDED_CHECKS_TOOL,
        "description": "Say which checks this checkout's change calls for, and whether each passed, failed or never ran on the files as they stand. Call it before run_check, to run what the change needs and nothing else. The change is every file that differs from where this branch left the default branch: committed, uncommitted and untracked ones, deleted ones, and both names of a renamed one. It names the changed files no check covers. It runs nothing.",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    })
}

impl Server<'_> {
    pub(crate) fn holds_no_unit(&mut self, tool: &str) -> Result<(), Answer> {
        match self.hold() {
            Ok(None) => Ok(()),
            Ok(Some(claim)) => Err(Answer::refused(format!(
                "{tool} reads this session's own checkout, and the session is working unit {} in a work tree of its own: run the checks its prompt names",
                claim.unit.id
            ))),
            Err(text) => Err(Answer::refused(text)),
        }
    }

    pub(crate) fn needed_checks(&mut self) -> Answer {
        if let Err(refused) = self.holds_no_unit(NEEDED_CHECKS_TOOL) {
            return refused;
        }
        let Served::Owner(owner) = &self.session else {
            return Answer::refused(format!(
                "{NEEDED_CHECKS_TOOL} is for a session with no unit"
            ));
        };
        match owner.scope.needed_checks(
            &mut self.store,
            self.os,
            self.clock.now(),
            &owner.repo,
            &owner.checks,
        ) {
            Ok(needed) => Answer::ok(needed.human()),
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}
