use jiff::SignedDuration;
use lane::{ASK_OWNER_TOOL, OwnerQuestion, Submitter};
use serde::Deserialize;
use serde_json::{Value, json};
use tracker::{Question, QuestionOption};

use super::harness_tool::{Beside, HarnessTool, Place};
use super::{NEEDS_A_UNIT, Served, Server};
use crate::tool_answer::Answer;

pub(super) const TOOL: HarnessTool = HarnessTool {
    name: ASK_OWNER_TOOL,
    says: "Ask the operator a question this work cannot go on without.",
    lanes_sessions: true,
    owners_sessions: |_| false,
    waits: false,
    beside: Beside::CallsThatWait,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(scope) => (scope.submitter == Submitter::Session)
            .then(|| ask_owner_tool(server.questions_take_defaults_after)),
        Served::Owner(_) => None,
    },
    call: |server, arguments| server.ask_owner(arguments),
};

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
    #[serde(default)]
    default_after_minutes: Option<u32>,
}

fn asked_to_wait(
    minutes: Option<u32>,
    shortest: Option<SignedDuration>,
) -> (Option<SignedDuration>, Option<String>) {
    let Some(minutes) = minutes else {
        return (None, None);
    };
    let asked = SignedDuration::from_mins(i64::from(minutes));
    match shortest {
        None => (
            None,
            Some(String::from(
                "This factory lets no question take its default by itself, so it waits for the operator however long that takes.",
            )),
        ),
        Some(shortest) if asked < shortest => (
            Some(shortest),
            Some(format!(
                "You asked for {asked:#}, and this factory's shortest time is {shortest:#}, so it waits {shortest:#}."
            )),
        ),
        Some(_) => (Some(asked), None),
    }
}

fn how_it_waits(question: &Question) -> String {
    question
        .takes_default
        .as_ref()
        .map(|later| format!(" It {later}."))
        .unwrap_or_default()
}

fn how_a_joined_one_waits(question: &Question) -> String {
    match &question.takes_default {
        Some(later) => format!(
            " It {later}: the longest time any of its askers gave, counted since it was first asked."
        ),
        None => String::from(" It waits for the operator, however long that takes."),
    }
}

impl Server<'_> {
    fn ask_owner(&mut self, arguments: Value) -> Answer {
        let shape = "ask_owner takes question, the question in one line; detail, what the operator needs to know; options, none or at least two of {key, label, changes}; default, the key you would pick; and, where the factory allows it, default_after_minutes, only together with default";
        let args: AskOwnerArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let Served::Lane(scope) = &self.session else {
            return Answer::refused(String::from(NEEDS_A_UNIT));
        };
        let (default_after, told) = asked_to_wait(
            args.default_after_minutes,
            self.questions_take_defaults_after,
        );
        if args.default_after_minutes.is_some() && args.default.is_none() {
            return Answer::refused(format!(
                "{shape}: {}",
                tracker::Error::DefaultAfterWithoutDefault
            ));
        }
        let told = told.map(|told| format!(" {told}")).unwrap_or_default();
        let asked = OwnerQuestion {
            question: args.question.trim().to_owned(),
            detail: args.detail,
            options: args.options,
            default: args.default,
            default_after,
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
                "asked the operator {} {:?}.{told}{} Finish what does not depend on the answer, then submit needs: the harness keeps the work tree for when the answer comes.",
                question.reference(),
                question.title,
                how_it_waits(&question)
            )),
            Ok(tracker::Asked::AlreadyOpen { question, .. }) => Answer::ok(format!(
                "not asked again: {} {:?} already asks this and is still open, so this session waits on it too.{} Finish what does not depend on the answer, then submit needs.",
                question.reference(),
                question.title,
                how_a_joined_one_waits(&question)
            )),
            Err(error @ lane::Error::Tracker(_)) => Answer::refused(format!("{shape}: {error}")),
            Err(error) => Answer::refused(error.to_string()),
        }
    }
}

fn ask_owner_tool(shortest: Option<SignedDuration>) -> Value {
    let mut tool = json!({
        "name": ASK_OWNER_TOOL,
        "description": "Ask the operator a question this work cannot go on without. Returns the question's id at once; the operator answers later. Then finish what does not depend on the answer and submit needs: the harness keeps the work tree for when the answer comes. A question whose title matches one already open is not asked twice: you get the open one's id.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "question": {
                    "type": "string",
                    "description": "The question, in one line the operator can answer without reading the code"
                },
                "detail": {
                    "type": "string",
                    "description": "What the operator needs to know to answer: what you found, and what each answer would mean for the work"
                },
                "options": {
                    "type": "array",
                    "description": "The choices, none or at least two; with none, the operator answers in words",
                    "items": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string", "description": "A short key in lowercase letters, digits and dashes" },
                            "label": { "type": "string", "description": "The choice in a few words" },
                            "changes": { "type": "string", "description": "What choosing it changes in the work" }
                        },
                        "required": ["key", "label", "changes"],
                        "additionalProperties": false
                    }
                },
                "default": {
                    "type": "string",
                    "description": "The key of the option you would pick"
                }
            },
            "required": ["question"],
            "additionalProperties": false
        }
    });
    if let Some(shortest) = shortest {
        tool["inputSchema"]["properties"]["default_after_minutes"] = json!({
            "type": "integer",
            "minimum": 1,
            "description": format!("Only together with default: after this many minutes with no answer the factory takes the default by itself and the work goes on. The time runs only while the factory does, and it is at least {shortest:#}. Give it when a wrong default is easy to put right. Leave it out when the operator must decide. A question already open keeps the longest time its askers gave, and waits for the operator once one of them gave none or another default.")
        });
    }
    tool
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;
    use lane::{ASK_OWNER_TOOL, PAST_ANSWERS_TOOL, Submitter};
    use serde_json::{Value, json};
    use tracker::{NewUnit, Tracker};

    use super::super::Server;
    use super::super::for_tests::{lane_session, serving};

    const HOUR: SignedDuration = SignedDuration::from_hours(1);

    fn called(server: &mut Server<'_>, tool: &str, arguments: Value) -> (bool, String) {
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        });
        let mut answer = Vec::new();
        server
            .serve([Ok(request.to_string())].into_iter(), &mut answer)
            .unwrap();
        let answer: Value = serde_json::from_slice(&answer).unwrap();
        let result = &answer["result"];
        (
            result["isError"].as_bool().unwrap(),
            result["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    fn in_a_session(server: &mut Server<'_>) {
        let now = server.clock.now();
        let mut tracker = Tracker::new(&mut server.store);
        let unit = NewUnit {
            title: "paint the shed",
            kind: "unit",
            ..NewUnit::default()
        };
        tracker.add_unit(&unit, now).unwrap();
        tracker.claim("lane-1", HOUR, now).unwrap().unwrap();
        server
            .store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'session', '{}', 0)",
                [],
            )
            .unwrap();
    }

    fn colour(title: &str, minutes: u32) -> Value {
        json!({
            "question": title,
            "options": [
                { "key": "green", "label": "Green", "changes": "it matches the door" },
                { "key": "red", "label": "Red", "changes": "it stands out" },
            ],
            "default": "green",
            "default_after_minutes": minutes,
        })
    }

    #[test]
    fn a_session_that_asks_for_less_than_the_factorys_time_gets_the_factorys_and_is_told() {
        let state = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        let session = lane_session(Submitter::Session, Vec::new());
        let mut server = serving(session, state.path(), &os);
        in_a_session(&mut server);
        let offers = |server: &Server<'_>| {
            super::ask_owner_tool(server.questions_take_defaults_after)["inputSchema"]["properties"]
                .get("default_after_minutes")
                .is_some()
        };

        assert!(!offers(&server));
        let (_, told) = called(&mut server, ASK_OWNER_TOOL, colour("Which door?", 5));
        assert!(told.contains("waits for the operator"), "{told}");

        server.questions_take_defaults_after = Some(HOUR * 2);
        assert!(offers(&server));
        let (_, told) = called(&mut server, ASK_OWNER_TOOL, colour("Which colour?", 5));
        assert!(
            told.contains(
                "You asked for 5m, and this factory's shortest time is 2h, so it waits 2h."
            ),
            "{told}"
        );
        let (_, told) = called(&mut server, ASK_OWNER_TOOL, colour("Which roof?", 180));
        assert!(!told.contains("shortest time"), "{told}");
        let mut no_default = colour("Which gate?", 180);
        no_default.as_object_mut().unwrap().remove("default");
        let (refused, told) = called(&mut server, ASK_OWNER_TOOL, no_default);
        assert!(refused && told.contains("only when it names one"), "{told}");

        let after: Vec<Option<SignedDuration>> = Tracker::new(&mut server.store)
            .questions()
            .unwrap()
            .into_iter()
            .map(|question| question.takes_default.map(|takes| takes.after))
            .collect();
        assert_eq!(after, [None, Some(HOUR * 2), Some(HOUR * 3)]);
    }

    #[test]
    fn a_session_that_joins_an_open_question_is_told_the_time_that_now_holds() {
        let state = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        let session = lane_session(Submitter::Session, Vec::new());
        let mut server = serving(session, state.path(), &os);
        in_a_session(&mut server);
        server.questions_take_defaults_after = Some(HOUR);
        let mut ask = |arguments| called(&mut server, ASK_OWNER_TOOL, arguments).1;

        ask(colour("Which colour?", 60));
        let longer = ask(colour("which colour", 480));
        assert!(longer.contains("not asked again: q:1"), "{longer}");
        assert!(longer.contains("for another 8h"), "{longer}");
        let shorter = ask(colour("which colour", 60));
        assert!(shorter.contains("for another 8h"), "{shorter}");
        let mut no_time = colour("which colour", 60);
        no_time
            .as_object_mut()
            .unwrap()
            .remove("default_after_minutes");
        for arguments in [no_time, colour("which colour", 60)] {
            let told = ask(arguments);
            assert!(
                told.contains("waits for the operator, however long"),
                "{told}"
            );
        }
    }

    #[test]
    fn past_answers_tells_a_default_nobody_objected_to_from_a_persons_answer() {
        let state = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        let session = lane_session(Submitter::Session, Vec::new());
        let mut server = serving(session, state.path(), &os);
        in_a_session(&mut server);
        server.questions_take_defaults_after = Some(HOUR);
        for title in ["Which colour?", "Which roof?"] {
            called(&mut server, ASK_OWNER_TOOL, colour(title, 60));
        }
        let later = server.clock.now() + HOUR;
        let mut tracker = Tracker::new(&mut server.store);
        tracker
            .answer(&"q:2".parse().unwrap(), Some("green"), "to match", later)
            .unwrap();
        tracker.count_towards_defaults(HOUR, later).unwrap();

        let (_, silent) = called(&mut server, PAST_ANSWERS_TOOL, json!({ "words": "colour" }));
        assert!(silent.contains("defaulted to green"), "{silent}");
        assert!(silent.contains("nobody answered within 1h"), "{silent}");
        assert!(silent.contains("no answer from the operator"), "{silent}");
        let (_, person) = called(&mut server, PAST_ANSWERS_TOOL, json!({ "words": "roof" }));
        assert!(person.contains("answered green"), "{person}");
        assert!(person.contains("answer given to this unit"), "{person}");
    }
}
