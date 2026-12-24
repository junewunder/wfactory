use lane::GithubRead;
use serde::Deserialize;
use serde_json::Value;

use super::{Served, Server};
use crate::tool_answer::Answer;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GithubReadArgs {
    kind: GithubRead,
    number: u64,
}

impl Server<'_> {
    pub(super) fn github_read(&self, arguments: Value) -> Answer {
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
                    .map_or_else(Answer::refused, Answer::ok);
            }
            Err(why) => return Answer::refused(why),
        }
        let dir = match &self.session {
            Served::Lane(scope) => &scope.workspace,
            Served::Owner(owner) => &owner.scope.checkout,
        };
        match lane::github_read(&self.gh, dir, args.kind, args.number) {
            Ok(log) if args.kind == GithubRead::Job => Answer::log(log),
            Ok(text) => Answer::ok(text),
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}
