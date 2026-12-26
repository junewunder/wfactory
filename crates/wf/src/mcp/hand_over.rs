use lane::HAND_OVER_TOOL;
use serde::Deserialize;
use serde_json::{Value, json};

use super::harness_tool::{Beside, HarnessTool, Place};
use super::{Served, Server};
use crate::output::Render;
use crate::tool_answer::Answer;

pub(super) const TOOL: HarnessTool = HarnessTool {
    name: HAND_OVER_TOOL,
    says: "Hand an open pull request to the stack lander, instead of merging it.",
    lanes_sessions: false,
    owners_sessions: |owners| owners.hands_over,
    waits: false,
    beside: Beside::CallsThatWait,
    place: |_| Place::AfterTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(_) => None,
        Served::Owner(owner) => owner.hands_over_to.as_ref().map(|_| hand_over_tool()),
    },
    call: |server, arguments| server.hand_over(arguments),
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HandOverArgs {
    number: u64,
}

impl Server<'_> {
    fn hand_over(&self, arguments: Value) -> Answer {
        let args: HandOverArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => {
                return Answer::refused(format!(
                    "hand_over takes number, the pull request's: {error}"
                ));
            }
        };
        let Served::Owner(owner) = &self.session else {
            return Answer::refused(String::from("only a session outside any unit hands over"));
        };
        let Some(repo) = &owner.hands_over_to else {
            return Answer::refused(crate::stack_lander::NOT_SET_UP.to_owned());
        };
        match lane::hand_over(&self.gh, repo, args.number, self.clock.now()) {
            Ok(Ok(handed)) => Answer::ok(handed.human()),
            Ok(Err(why)) => Answer::refused(why),
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}

fn hand_over_tool() -> Value {
    json!({
        "name": HAND_OVER_TOOL,
        "description": "Hand an open pull request to the stack lander, instead of merging it. It merges the pull request with the others that wait, checks them together and lands them, so run no full check first. Push every commit before the call: a later push does not land until it is handed over again. The answer says when no stack lander runs. If the pull request conflicts or fails the check, a comment on it says why, and no unit fixes it.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "number": {"type": "integer", "minimum": 1, "description": "The pull request's number"}
            },
            "required": ["number"],
            "additionalProperties": false
        }
    })
}
