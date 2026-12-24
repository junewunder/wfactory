use serde::Deserialize;
use serde_json::Value;

use super::{Served, Server};
use crate::output::Render;
use crate::tool_answer::Answer;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HandOverArgs {
    number: u64,
}

impl Server<'_> {
    pub(super) fn hand_over(&self, arguments: Value) -> Answer {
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
