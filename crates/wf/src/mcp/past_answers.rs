use lane::{PAST_ANSWERS_TOOL, Submitter};
use serde::Deserialize;
use serde_json::{Value, json};
use tracker::{Question, QuestionOption, Resolution, Tracker, UnitId};

use super::harness_tool::{Beside, HarnessTool, Place};
use super::{Served, Server};
use crate::tool_answer::Answer;

pub(super) const TOOL: HarnessTool = HarnessTool {
    name: PAST_ANSWERS_TOOL,
    says: "Search the questions the owner has already answered or withdrawn, and those that took their default because nobody answered, by words in their title, detail and note.",
    lanes_sessions: true,
    owners_sessions: |_| true,
    waits: false,
    beside: Beside::AnyCall,
    place: |session| match session {
        Served::Owner(owner) if owner.taking.is_none() => Place::First,
        Served::Owner(_) | Served::Lane(_) => Place::BeforeTheFactorys,
    },
    offer: |server| match &server.session {
        Served::Lane(scope) => (scope.submitter == Submitter::Session).then(past_answers_tool),
        Served::Owner(_) => Some(past_answers_tool()),
    },
    call: |server, arguments| server.past_answers(arguments),
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PastAnswersArgs {
    #[serde(alias = "query")]
    words: String,
}

pub const PAST_ANSWERS_SHOWN: usize = 10;

impl Server<'_> {
    fn past_answers(&mut self, arguments: Value) -> Answer {
        let args: PastAnswersArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => {
                return Answer::refused(format!(
                    "past_answers takes exactly one of words or query: {error}"
                ));
            }
        };
        let searching = match self.unit_held() {
            Ok(unit) => unit,
            Err(text) => return Answer::refused(text),
        };
        let found = match lane::past_answers(&self.store, &args.words) {
            Ok(found) => found,
            Err(error) => return Answer::refused(error.to_string()),
        };
        if found.is_empty() {
            return Answer::ok(format!("no settled question matches {:?}", args.words));
        }
        let shown: Result<Vec<String>, String> = found
            .iter()
            .take(PAST_ANSWERS_SHOWN)
            .map(|question| {
                let mut text = format!(
                    "{} {:?}: {}",
                    question.reference(),
                    question.title,
                    question.resolution_text().unwrap_or_default()
                );
                if let Some(chosen) = chosen_option(question) {
                    text.push_str(&format!(" ({}: {})", chosen.label, chosen.changes));
                }
                if !question.detail.is_empty() {
                    text.push_str(&format!("\n  asked with: {}", question.detail));
                }
                text.push_str(&format!("\n  {}", self.asked_for(question, searching)?));
                Ok(text)
            })
            .collect();
        let shown = match shown {
            Ok(shown) => shown,
            Err(text) => return Answer::refused(text),
        };
        let more = found.len().saturating_sub(PAST_ANSWERS_SHOWN);
        let mut text = shown.join("\n");
        if more > 0 {
            text.push_str(&format!(
                "\n{more} more match: narrow the words to see them"
            ));
        }
        Answer::ok(text)
    }

    fn unit_held(&mut self) -> Result<Option<UnitId>, String> {
        let holder = match &self.session {
            Served::Lane(scope) => return Ok(Some(scope.unit.id)),
            Served::Owner(owner) => owner
                .taking
                .as_ref()
                .and_then(|taking| taking.holder.clone()),
        };
        let Some(holder) = holder else {
            return Ok(None);
        };
        let held = Tracker::new(&mut self.store)
            .held_by(&holder)
            .map_err(|error| error.to_string())?;
        Ok(held.first().map(|claim| claim.unit.id))
    }

    fn asked_for(
        &mut self,
        question: &Question,
        searching: Option<UnitId>,
    ) -> Result<String, String> {
        let Some(asked) = question.asked_by else {
            return Ok(String::from("asked outside any unit"));
        };
        let (unit, _) = Tracker::new(&mut self.store)
            .show(asked.unit)
            .map_err(|error| error.to_string())?;
        let resolved = match &question.resolution {
            Some(Resolution::Withdrawn { .. }) => "question withdrawn for",
            Some(Resolution::Defaulted { .. }) => {
                "no answer of the owner's, default taken by the factory for"
            }
            Some(Resolution::Answered { .. }) | None => "answer given to",
        };
        let named = format!("{} (unit {})", unit.title, unit.id);
        Ok(match searching {
            Some(searching) if searching == unit.id => format!("{resolved} this unit, {named}"),
            Some(_) => format!("{resolved} another unit, {named}"),
            None => format!("{resolved} {named}; this session holds no unit"),
        })
    }
}

fn past_answers_tool() -> Value {
    json!({
        "name": PAST_ANSWERS_TOOL,
        "description": "Search the questions the owner has already answered or withdrawn, and those that took their default because nobody answered, by words in their title, detail and note. A default taken is not a decision of the owner's, and its hit says so. Give the search terms as either words or query. Look here before asking the owner. The answer may already be given. Each hit names the unit that asked and says whether it is this session's: an answer given to another unit was about that unit's work.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "words": {
                    "type": "string",
                    "description": "Words to look for. A question matching more of them comes first."
                },
                "query": {
                    "type": "string",
                    "description": "Another name for words"
                }
            },
            "additionalProperties": false
        }
    })
}

fn chosen_option(question: &tracker::Question) -> Option<&QuestionOption> {
    match question.resolution.as_ref()? {
        tracker::Resolution::Answered {
            chosen: Some(key), ..
        }
        | tracker::Resolution::Defaulted { chosen: key, .. } => question.option(key),
        _ => None,
    }
}
