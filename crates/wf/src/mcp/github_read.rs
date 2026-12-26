use lane::{GITHUB_READ_TOOL, GithubRead};
use serde::Deserialize;
use serde_json::{Value, json};

use super::harness_tool::{HarnessTool, Place};
use super::{Served, Server};
use crate::tool_answer::Answer;

pub(super) const TOOL: HarnessTool = HarnessTool {
    name: GITHUB_READ_TOOL,
    says: "Read an issue or pull request with its comments, or the failed log of a GitHub Actions job in this checkout's repository.",
    lanes_sessions: true,
    owners_sessions: |_| true,
    waits: false,
    place: |_| Place::AfterTheFactorys,
    offer: |_| Some(github_read_tool()),
    call: |server, arguments| server.github_read(arguments),
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GithubReadArgs {
    kind: GithubRead,
    number: u64,
}

impl Server<'_> {
    fn github_read(&self, arguments: Value) -> Answer {
        let args: GithubReadArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => {
                return Answer::refused(format!(
                    "github_read takes kind (issue, pr or job) and number: {error}"
                ));
            }
        };
        if args.number == 0 {
            return Answer::refused(String::from("give github_read a positive number"));
        }
        match lane::KeptTexts::in_state_dir(&self.state_dir) {
            Ok(None) => {}
            Ok(Some(kept)) => {
                return kept
                    .answer(args.kind, args.number)
                    .map_or_else(Answer::refused, Answer::in_parts);
            }
            Err(why) => return Answer::refused(why),
        }
        let dir = match &self.session {
            Served::Lane(scope) => &scope.workspace,
            Served::Owner(owner) => &owner.scope.checkout,
        };
        match lane::github_read(&self.gh, dir, args.kind, args.number) {
            Ok(log) if args.kind == GithubRead::Job => Answer::in_parts(log).keeping_its_end(),
            Ok(read) => Answer::in_parts(read),
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}

fn github_read_tool() -> Value {
    json!({
        "name": GITHUB_READ_TOOL,
        "description": "Read an issue or pull request with its comments, or the failed log of a GitHub Actions job in this checkout's repository. Text by accounts the factory does not read is left out, and leftOut says how much. During a rate limit wait the answer says when to try again.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "kind": {"type": "string", "enum": ["issue", "pr", "job"]},
                "number": {"type": "integer", "minimum": 1, "description": "Issue or pull request number, or Actions job ID"}
            },
            "required": ["kind", "number"],
            "additionalProperties": false
        }
    })
}
