use std::path::Path;

use lane::{PAST_ANSWERS_TOOL, Submitter};
use serde::Deserialize;
use serde_json::{Value, json};
use tracker::{Question, QuestionOption, Resolution, Sought, Tracker, UnitId};

use super::harness_tool::{Beside, HarnessTool, Place};
use super::{Served, Server};
use crate::tool_answer::Answer;

pub(super) const TOOL: HarnessTool = HarnessTool {
    name: PAST_ANSWERS_TOOL,
    says: "Search the questions the operator has already answered or withdrawn, and those that took their default because nobody answered, by words in their title, detail and note.",
    lanes_sessions: true,
    owners_sessions: |_| true,
    waits: false,
    beside: Beside::AnyCall,
    place: |session| match session {
        Served::Owner(owner) if owner.taking.is_none() => Place::First,
        Served::Owner(_) | Served::Lane(_) => Place::BeforeTheFactorys,
    },
    offer: |server| match &server.session {
        Served::Lane(scope) => {
            (scope.submitter == Submitter::Session).then(|| past_answers_tool(false))
        }
        Served::Owner(_) => Some(past_answers_tool(server.searches_sessions.is_some())),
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
const GIVEN_TO_UNITS: &str = "Asked for units:";
const GIVEN_IN_SESSIONS: &str =
    "Asked in sessions a person opened, the newest answer to each question first:";
const DESCRIPTION: &str = "Search the questions the operator has already answered or withdrawn, and those that took their default because nobody answered, by words in their title, detail and note. Each hit says when the factory took a default without an answer from the operator. Give the search terms as either words or query. Look here before asking the operator. The answer may already be given. Each hit names the unit that asked and says whether it is this session's: an answer given to another unit was about that unit's work.";
const SEARCHES_SESSIONS_TOO: &str = "It also finds what a person answered in the sessions they opened here, and the calls they refused with a reason, in a part of their own with date and session. A question answered in different ways is shown with each answer, the newest first.";

pub type SearchesSessions = fn(&Path, &Sought) -> anyhow::Result<Vec<String>>;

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
        let of_units = match self.answers_given_to_units(&args.words) {
            Ok(found) => found,
            Err(text) => return Answer::refused(text),
        };
        let of_sessions = self.answers_given_in_sessions(&args.words);
        Answer::ok(match (of_units, of_sessions) {
            (None, None) => format!("no settled question matches {:?}", args.words),
            (Some(of_units), None) => of_units,
            (None, Some(of_sessions)) => of_sessions,
            (Some(of_units), Some(of_sessions)) => {
                format!("{GIVEN_TO_UNITS}\n{of_units}\n\n{of_sessions}")
            }
        })
    }

    fn answers_given_in_sessions(&self, words: &str) -> Option<String> {
        let Served::Owner(_) = &self.session else {
            return None;
        };
        let searches = self.searches_sessions?;
        let found = match searches(&self.state_dir, &Sought::new(words)) {
            Ok(found) => found,
            Err(error) => {
                let error = format!("{error:#}");
                tracing::warn!(name: "mcp.sessions_not_searched", error, "mcp.sessions_not_searched");
                return Some(format!(
                    "What a person answered in their sessions could not be searched: {error}"
                ));
            }
        };
        (!found.is_empty()).then(|| {
            let shown = found.iter().take(PAST_ANSWERS_SHOWN).cloned().collect();
            format!(
                "{GIVEN_IN_SESSIONS}\n{}",
                with_the_rest_counted(shown, found.len())
            )
        })
    }

    fn answers_given_to_units(&mut self, words: &str) -> Result<Option<String>, String> {
        let searching = self.unit_held()?;
        let found = lane::past_answers(&self.store, words).map_err(|error| error.to_string())?;
        if found.is_empty() {
            return Ok(None);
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
        Ok(Some(with_the_rest_counted(shown?, found.len())))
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
                "no answer from the operator, default taken by the factory for"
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

fn with_the_rest_counted(shown: Vec<String>, found: usize) -> String {
    let more = found.saturating_sub(shown.len());
    let mut text = shown.join("\n");
    if more > 0 {
        text.push_str(&format!(
            "\n{more} more match: narrow the words to see them"
        ));
    }
    text
}

fn past_answers_tool(searches_sessions: bool) -> Value {
    let description = match searches_sessions {
        true => format!("{DESCRIPTION} {SEARCHES_SESSIONS_TOO}"),
        false => DESCRIPTION.to_owned(),
    };
    json!({
        "name": PAST_ANSWERS_TOOL,
        "description": description,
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

#[cfg(test)]
mod tests {
    use lane::{PAST_ANSWERS_TOOL, Submitter};
    use serde_json::json;
    use tracker::{NewQuestion, Tracker};

    use super::{GIVEN_IN_SESSIONS, GIVEN_TO_UNITS, PAST_ANSWERS_SHOWN, SearchesSessions};
    use crate::mcp::for_tests::{lane_session, owner_session, serving};
    use crate::mcp::{Served, Server};

    const FINDS_TWO: SearchesSessions = |_, sought| {
        Ok(vec![
            String::from("- in a chat");
            2 * sought.count_in("roof")
        ])
    };
    const FINDS_NOTHING: SearchesSessions = |_, _| Ok(Vec::new());
    const FINDS_MANY: SearchesSessions =
        |_, _| Ok(vec![String::from("- in a chat"); PAST_ANSWERS_SHOWN + 3]);
    const FAILS: SearchesSessions = |_, _| Err(anyhow::anyhow!("the folder is locked"));

    fn answered(server: &mut Server<'_>, title: &str) {
        let now = server.clock.now();
        let mut tracker = Tracker::new(&mut server.store);
        let asked = NewQuestion {
            title,
            ..NewQuestion::default()
        };
        let asked = tracker.add_question(&asked, now).unwrap();
        tracker
            .answer(&asked.reference(), None, "slate", now)
            .unwrap();
    }

    fn found(server: &mut Server<'_>, searches: Option<SearchesSessions>, words: &str) -> String {
        server.searches_sessions = searches;
        let params = json!({"name": PAST_ANSWERS_TOOL, "arguments": {"words": words}});
        let Ok(result) = server.call(&params) else {
            panic!("past_answers is offered here");
        };
        assert_eq!(result["isError"], false, "{result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }

    fn described(server: &mut Server<'_>, searches: Option<SearchesSessions>) -> String {
        server.searches_sessions = searches;
        let tools = server.tool_list();
        let tool = tools.iter().find(|tool| tool["name"] == PAST_ANSWERS_TOOL);
        tool.unwrap()["description"].as_str().unwrap().to_owned()
    }

    fn with_a_roof(session: Served, check: impl FnOnce(&mut Server<'_>)) {
        let state = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        let mut server = serving(session, state.path(), &os);
        answered(&mut server, "Which roof?");
        check(&mut server);
    }

    #[test]
    fn a_lanes_session_is_told_nothing_of_a_persons_sessions() {
        with_a_roof(lane_session(Submitter::Session, Vec::new()), |server| {
            let today = found(server, None, "roof");
            assert_eq!(found(server, Some(FINDS_TWO), "roof"), today);
            assert_eq!(found(server, Some(FAILS), "roof"), today);
            let described_today = described(server, None);
            assert_eq!(described(server, Some(FINDS_TWO)), described_today);
        });
    }

    #[test]
    fn a_persons_session_gets_answers_of_units_and_of_sessions_told_apart() {
        with_a_roof(owner_session(false), |server| {
            let today = found(server, None, "roof");
            assert!(today.starts_with("q:1 \"Which roof?\": answered at "));
            assert_eq!(found(server, Some(FINDS_NOTHING), "roof"), today);
            assert_eq!(
                found(server, Some(FINDS_TWO), "roof"),
                format!(
                    "{GIVEN_TO_UNITS}\n{today}\n\n{GIVEN_IN_SESSIONS}\n- in a chat\n- in a chat"
                )
            );
            assert_eq!(
                found(server, Some(FINDS_TWO), "door"),
                "no settled question matches \"door\""
            );
            assert_ne!(described(server, Some(FINDS_TWO)), described(server, None));
        });
    }

    #[test]
    fn answers_of_sessions_left_out_are_counted_and_a_search_that_fails_is_told() {
        with_a_roof(owner_session(false), |server| {
            let many = found(server, Some(FINDS_MANY), "door");
            assert_eq!(many.matches("- in a chat").count(), PAST_ANSWERS_SHOWN);
            assert!(many.ends_with("\n3 more match: narrow the words to see them"));
            let failed = found(server, Some(FAILS), "roof");
            assert!(failed.contains("Which roof?"), "{failed}");
            assert!(failed.contains("the folder is locked"), "{failed}");
        });
    }
}
