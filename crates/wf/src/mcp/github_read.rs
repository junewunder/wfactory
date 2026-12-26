use lane::{GITHUB_READ_TOOL, GithubAsk};
use serde_json::{Value, json};

use super::harness_tool::{Beside, HarnessTool, Place};
use super::{Served, Server};
use crate::tool_answer::{ANSWER_LIMIT_BYTES, Answer};

pub(super) const TOOL: HarnessTool = HarnessTool {
    name: GITHUB_READ_TOOL,
    says: "Read this checkout's repository on GitHub: an issue or pull request with its comments, a list of either, the files a pull request changes and their diff, its failed checks, or the failed log of a GitHub Actions job.",
    lanes_sessions: true,
    owners_sessions: |_| true,
    waits: false,
    beside: Beside::AnyCall,
    place: |_| Place::AfterTheFactorys,
    offer: |_| Some(github_read_tool()),
    call: |server, arguments| server.github_read(arguments),
};

const TAKES: &str = "github_read takes kind (issue, pr, job, issues, prs, changes or checks), with number for issue, pr, job, changes and checks, file for changes, and state, label, author and words for issues and prs";

impl Server<'_> {
    fn github_read(&self, arguments: Value) -> Answer {
        if arguments["number"] == 0 {
            return Answer::refused(String::from("give github_read a positive number"));
        }
        let ask: GithubAsk = match serde_json::from_value(arguments) {
            Ok(ask) => ask,
            Err(error) => return Answer::refused(format!("{TAKES}: {error}")),
        };
        match lane::KeptTexts::in_state_dir(&self.state_dir) {
            Ok(None) => {}
            Ok(Some(kept)) => {
                return ask
                    .by_number()
                    .ok_or_else(|| kept.not_kept())
                    .and_then(|(kind, number)| kept.answer(kind, number))
                    .map_or_else(Answer::refused, Answer::in_parts);
            }
            Err(why) => return Answer::refused(why),
        }
        let dir = match &self.session {
            Served::Lane(scope) => &scope.workspace,
            Served::Owner(owner) => &owner.scope.checkout,
        };
        match ask.answer(&self.gh, dir, ANSWER_LIMIT_BYTES) {
            Ok(log) if matches!(ask, GithubAsk::Job { .. }) => {
                Answer::in_parts(log).keeping_its_end()
            }
            Ok(read) => Answer::in_parts(read),
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}

fn github_read_tool() -> Value {
    json!({
        "name": GITHUB_READ_TOOL,
        "description": "Read this checkout's repository on GitHub: an issue or pull request with its comments, a list of either, the files a pull request changes and their diff, its failed checks, or the failed log of a GitHub Actions job. The kinds issues and prs give a list, newest first, by state, label, author or words. changes gives each file with its line counts, and the whole diff if it fits or the diff of one file. checks gives the job number to ask for with job. Text by accounts the factory does not read is left out, and leftOut says how much. During a rate limit wait the answer says when to try again.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "kind": {"type": "string", "enum": ["issue", "pr", "job", "issues", "prs", "changes", "checks"]},
                "number": {"type": "integer", "minimum": 1, "description": "Issue or pull request number, or Actions job ID. Needed for every kind but issues and prs, which take none"},
                "file": {"type": "string", "description": "For changes only: the path of the one file whose diff to give"},
                "state": {"type": "string", "enum": ["open", "closed", "merged", "all"], "description": "For issues and prs only: open if left out. merged is for prs, and closed includes merged ones"},
                "label": {"type": "string", "description": "For issues and prs only: a label each has"},
                "author": {"type": "string", "description": "For issues and prs only: the login of the account that opened them"},
                "words": {"type": "string", "description": "For issues and prs only: words each has in its title, body or comments"}
            },
            "required": ["kind"],
            "additionalProperties": false
        }
    })
}
