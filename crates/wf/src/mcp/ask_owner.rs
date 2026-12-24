use lane::OwnerQuestion;
use serde::Deserialize;
use serde_json::Value;
use tracker::QuestionOption;

use super::{NEEDS_A_UNIT, Served, Server};
use crate::tool_answer::Answer;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskOwnerArgs {
    question: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    options: Vec<QuestionOption>,
    #[serde(default)]
    default: Option<String>,
}

impl Server<'_> {
    pub(super) fn ask_owner(&mut self, arguments: Value) -> Answer {
        let shape = "ask_owner takes question, the question in one line; detail, what the owner needs to know; options, none or at least two of {key, label, changes}; and default, the key you would pick";
        let args: AskOwnerArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let Served::Lane(scope) = &self.session else {
            return Answer::refused(String::from(NEEDS_A_UNIT));
        };
        let asked = OwnerQuestion {
            question: args.question.trim().to_owned(),
            detail: args.detail,
            options: args.options,
            default: args.default,
        };
        match lane::ask_owner(
            &mut self.store,
            scope.unit.id,
            scope.attempt,
            scope.effect,
            &asked,
            self.clock.now(),
        ) {
            Ok(tracker::Asked::New(question)) => Answer::ok(format!(
                "asked the owner {} {:?}. Finish what does not depend on the answer, then submit needs: the harness keeps the work tree for when the answer comes.",
                question.reference(),
                question.title
            )),
            Ok(tracker::Asked::AlreadyOpen(question)) => Answer::ok(format!(
                "not asked again: {} {:?} already asks this and is still open, so this session waits on it too. Finish what does not depend on the answer, then submit needs.",
                question.reference(),
                question.title
            )),
            Err(error @ lane::Error::Tracker(_)) => Answer::refused(format!("{shape}: {error}")),
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}
