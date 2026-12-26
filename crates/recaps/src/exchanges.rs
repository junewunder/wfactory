use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::path::PathBuf;

use facts::{
    ASKED_FOR_ANOTHER_ROUND, CLOSED_BY_A_CHAT_MESSAGE, Event, FROM_THE_APP, PersonsAnswers,
    RefusedByAPerson, WANTS_TO_CLARIFY, What, was_stopped_while_it_ran,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wf::hook::{App, Call};

pub const ASKS_THE_PERSON: &str = "AskUserQuestion";
const A_SUBAGENT_WITHOUT_A_NAME: &str = "not named";
const BETWEEN_CHOICES: &str = ", ";
const ANSWERS_TOLD: [(&str, &str); 2] = [
    (
        "Your questions have been answered: ",
        ". You can now continue",
    ),
    ("The user answered: ", ". Read the answers carefully"),
];
const WRITTEN_FOR_NO_ANSWER: [(&str, Unanswered); 5] = [
    ("[No preference]", Unanswered::Skipped),
    ("The user skipped this question", Unanswered::Skipped),
    ("[User dismissed", Unanswered::Dismissed),
    (
        "[User did not answer this question",
        Unanswered::NoAnswerSeen,
    ),
    (
        "The user did not answer this question.",
        Unanswered::NoAnswerSeen,
    ),
];
const NOBODY_ANSWERED: [(&str, Unanswered); 3] = [
    ("No response after ", Unanswered::RanOutOfTime),
    ("The user did not answer", Unanswered::NoAnswerSeen),
    (
        "The app reported that nobody answered",
        Unanswered::NoAnswerSeen,
    ),
];
const WRITTEN_BY_THE_APP: [(&str, Unanswered); 4] = [
    (CLOSED_BY_A_CHAT_MESSAGE, Unanswered::WroteAMessageInstead),
    (FROM_THE_APP, Unanswered::NoAnswerSeen),
    (ASKED_FOR_ANOTHER_ROUND, Unanswered::NoAnswerSeen),
    (WANTS_TO_CLARIFY, Unanswered::Dismissed),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferedOption {
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unanswered {
    NoAnswerSeen,
    RanOutOfTime,
    Skipped,
    Dismissed,
    WroteAMessageInstead,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Chose(Vec<String>),
    Typed(String),
    ChoseAndTyped(String),
    Unanswered(Unanswered),
    NotKnown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub question: String,
    pub options: Vec<OfferedOption>,
    pub reply: Reply,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub at: Timestamp,
    pub call: Option<String>,
    pub subagent: Option<String>,
    pub parts: Vec<Part>,
    pub ended_at: Option<Timestamp>,
    pub typed_instead: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedCall {
    pub at: Timestamp,
    pub call: Option<String>,
    pub subagent: Option<String>,
    pub what: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WithThePerson {
    pub questions: Vec<Question>,
    pub refused: Vec<RefusedCall>,
    pub some_unread: bool,
}

#[derive(Debug, Default)]
pub struct Exchanges {
    pub questions: Vec<Question>,
    pub refused: Vec<RefusedCall>,
    pub folders_of_subagents: Vec<PathBuf>,
    pub some_unread: bool,
    seen: HashSet<String>,
    awaited: HashMap<String, Awaited>,
}

#[derive(Debug)]
enum Awaited {
    Answers {
        question: Question,
        several: Vec<bool>,
    },
    Leave(RefusedCall),
}

struct Answer<'a> {
    at: Timestamp,
    failed: bool,
    never_ran: bool,
    refused: Option<&'a RefusedByAPerson>,
    answers: Option<&'a PersonsAnswers>,
    said: &'a str,
}

fn what_is_called(call: &Call) -> String {
    let app = App::ClaudeCode;
    if let Some(command) = app.shell_command(call) {
        return format!("{}: {command}", call.tool);
    }
    let files = app.edited_files(call);
    let about = match files.is_empty() {
        true => call.input.to_string(),
        false => files
            .iter()
            .map(|file| file.to_string_lossy())
            .collect::<Vec<_>>()
            .join(BETWEEN_CHOICES),
    };
    format!("{}: {about}", call.tool)
}

fn parts_of(input: &Value) -> (Vec<Part>, Vec<bool>) {
    let words = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let every = |value: &Value| value.as_array().cloned().unwrap_or_default();
    every(&input["questions"])
        .iter()
        .map(|put| {
            let part = Part {
                question: words(&put["question"]),
                options: every(&put["options"])
                    .iter()
                    .map(|option| OfferedOption {
                        label: words(&option["label"]),
                        description: words(&option["description"]),
                    })
                    .collect(),
                reply: Reply::Unanswered(Unanswered::NoAnswerSeen),
                note: None,
            };
            (part, put["multiSelect"] == true)
        })
        .unzip()
}

fn choices_in(answer: &str, options: &[OfferedOption]) -> Option<Vec<String>> {
    options.iter().find_map(|option| {
        let rest = answer.strip_prefix(option.label.as_str())?;
        if option.label.is_empty() {
            return None;
        }
        let first = vec![option.label.clone()];
        if rest.is_empty() {
            return Some(first);
        }
        let others = choices_in(rest.strip_prefix(BETWEEN_CHOICES)?, options)?;
        Some([first, others].concat())
    })
}

fn why_among(written: &[(&str, Unanswered)], text: &str) -> Option<Unanswered> {
    let text = text.trim_start();
    written
        .iter()
        .find(|(start, _)| text.starts_with(start))
        .map(|(_, why)| *why)
}

fn reply_in(answer: &str, options: &[OfferedOption], several: bool) -> Reply {
    let is_offered = |text: &str| options.iter().any(|option| option.label == text);
    if answer.trim().is_empty() {
        return Reply::Unanswered(Unanswered::Skipped);
    }
    if is_offered(answer) {
        return Reply::Chose(vec![answer.to_owned()]);
    }
    let nobody = why_among(&WRITTEN_FOR_NO_ANSWER, answer);
    if let Some(why) = nobody.or_else(|| why_among(&WRITTEN_BY_THE_APP, answer)) {
        return Reply::Unanswered(why);
    }
    if !several {
        return Reply::Typed(answer.to_owned());
    }
    if let Some(chosen) = choices_in(answer, options) {
        return Reply::Chose(chosen);
    }
    match answer.split(BETWEEN_CHOICES).any(is_offered) {
        true => Reply::ChoseAndTyped(answer.to_owned()),
        false => Reply::Typed(answer.to_owned()),
    }
}

fn why_unanswered(told: &str) -> Option<Unanswered> {
    match told {
        "skipped" => Some(Unanswered::Skipped),
        "dismissed" => Some(Unanswered::Dismissed),
        "replied_in_chat" => Some(Unanswered::WroteAMessageInstead),
        _ => None,
    }
}

fn answers_told_in<'a>(said: &'a str, parts: &[Part]) -> Option<Vec<&'a str>> {
    let told = ANSWERS_TOLD.iter().find_map(|(start, end)| {
        let (told, _) = said.strip_prefix(start)?.rsplit_once(end)?;
        told.strip_suffix('"')
    })?;
    let begins = |part: &Part| format!("\"{}\"=\"", part.question);
    let (first, others) = parts.split_first()?;
    let mut rest = told.strip_prefix(begins(first).as_str())?;
    let mut answers = Vec::new();
    for part in others {
        let (answer, after) = rest.split_once(&format!("\", {}", begins(part)))?;
        answers.push(answer);
        rest = after;
    }
    answers.push(rest);
    answers
        .iter()
        .all(|answer| !answer.contains('"'))
        .then_some(answers)
}

impl Question {
    fn is_unanswered_as(&mut self, why: Unanswered) {
        for part in &mut self.parts {
            part.reply = Reply::Unanswered(why);
        }
    }

    fn take_answers(&mut self, several: &[bool], answers: &PersonsAnswers) {
        let instead = answers.typed_instead.as_deref();
        let by_the_app = instead.and_then(|text| why_among(&WRITTEN_BY_THE_APP, text));
        if by_the_app == Some(Unanswered::WroteAMessageInstead) {
            self.is_unanswered_as(Unanswered::WroteAMessageInstead);
            return;
        }
        if by_the_app.is_none() {
            self.typed_instead.clone_from(&answers.typed_instead);
        }
        for (part, several) in self.parts.iter_mut().zip(several) {
            part.note = answers.notes.get(&part.question).cloned();
            let told = answers.why_unanswered.get(&part.question);
            let told = told.and_then(|told| why_unanswered(told));
            part.reply = match answers.to_each.get(&part.question) {
                Some(answer) if told.is_none() => reply_in(answer, &part.options, *several),
                _ => Reply::Unanswered(told.unwrap_or(Unanswered::NoAnswerSeen)),
            };
        }
    }

    fn take_words(&mut self, several: &[bool], said: &str) {
        let nobody = why_among(&NOBODY_ANSWERED, said);
        if let Some(why) = nobody.or_else(|| why_among(&WRITTEN_BY_THE_APP, said)) {
            self.is_unanswered_as(why);
            return;
        }
        let answers: Option<Vec<String>> = answers_told_in(said, &self.parts)
            .map(|answers| answers.into_iter().map(str::to_owned).collect());
        for (nth, (part, several)) in self.parts.iter_mut().zip(several).enumerate() {
            part.reply = match answers.as_ref().and_then(|answers| answers.get(nth)) {
                Some(answer) => reply_in(answer, &part.options, *several),
                None => Reply::NotKnown,
            };
        }
    }
}

impl Exchanges {
    pub fn read_subagent(&mut self, name: &str, transcript: impl BufRead) -> std::io::Result<()> {
        let unread_lines = facts::read(transcript, |event| {
            if let Some(folder) = &event.folder
                && !self.folders_of_subagents.contains(folder)
            {
                self.folders_of_subagents.push(folder.clone());
            }
            self.take(&event, Some(name));
        });
        self.end();
        self.some_unread |= unread_lines? > 0;
        Ok(())
    }

    pub fn take(&mut self, event: &Event, subagent: Option<&str>) {
        match &event.what {
            What::Call {
                id, tool, input, ..
            } => {
                if let Some(id) = id
                    && !self.seen.insert(id.clone())
                {
                    return;
                }
                let its_own = event.subagent.as_deref();
                let of_a_subagent = event
                    .by_subagent
                    .then(|| its_own.unwrap_or(A_SUBAGENT_WITHOUT_A_NAME));
                let by = subagent.or(of_a_subagent).map(str::to_owned);
                self.called(event.at, id.clone(), by, (tool, input));
            }
            What::Result {
                call: Some(call),
                failed,
                refused,
                refused_by_a_person,
                answers,
                said,
                ..
            } => {
                if let Some(awaited) = self.awaited.remove(call) {
                    let answer = Answer {
                        at: event.at,
                        failed: *failed,
                        never_ran: *refused,
                        refused: refused_by_a_person.as_ref(),
                        answers: answers.as_ref(),
                        said,
                    };
                    self.answered(awaited, &answer);
                }
            }
            _ => {}
        }
    }

    fn called(
        &mut self,
        at: Timestamp,
        id: Option<String>,
        subagent: Option<String>,
        (tool, input): (&str, &Value),
    ) {
        let call = id.clone();
        let awaited = if tool == ASKS_THE_PERSON {
            let (parts, several) = parts_of(input);
            let question = Question {
                at,
                call,
                subagent,
                parts,
                ended_at: None,
                typed_instead: None,
            };
            Awaited::Answers { question, several }
        } else {
            let what = what_is_called(&Call {
                id: None,
                tool: tool.to_owned(),
                input: input.clone(),
            });
            Awaited::Leave(RefusedCall {
                at,
                call,
                subagent,
                what,
                reason: None,
            })
        };
        match (id, awaited) {
            (Some(id), awaited) => {
                self.awaited.insert(id, awaited);
            }
            (None, Awaited::Answers { mut question, .. }) => {
                for part in &mut question.parts {
                    part.reply = Reply::NotKnown;
                }
                self.questions.push(question);
            }
            (None, Awaited::Leave(_)) => {}
        }
    }

    fn answered(&mut self, awaited: Awaited, answer: &Answer<'_>) {
        let given = answer.refused.and_then(|refused| refused.reason.clone());
        let by_the_app = given
            .as_deref()
            .and_then(|reason| why_among(&WRITTEN_BY_THE_APP, reason));
        let reason = given.filter(|_| by_the_app.is_none());
        match awaited {
            Awaited::Leave(call) => {
                if answer.refused.is_some() {
                    self.refused.push(RefusedCall { reason, ..call });
                }
            }
            Awaited::Answers {
                mut question,
                several,
            } => {
                question.ended_at = Some(answer.at);
                if answer.refused.is_some() {
                    question.is_unanswered_as(by_the_app.unwrap_or(Unanswered::Dismissed));
                    question.typed_instead = reason;
                } else if answer.never_ran && !was_stopped_while_it_ran(answer.said) {
                    return;
                } else if let Some(answers) = answer.answers {
                    if answers.ran_out_of_time {
                        question.is_unanswered_as(Unanswered::RanOutOfTime);
                    } else {
                        question.take_answers(&several, answers);
                    }
                } else if !answer.failed || why_among(&WRITTEN_BY_THE_APP, answer.said).is_some() {
                    question.take_words(&several, answer.said);
                }
                self.questions.push(question);
            }
        }
    }

    pub fn end(&mut self) {
        let left = self
            .awaited
            .drain()
            .filter_map(|(_, awaited)| match awaited {
                Awaited::Answers { question, .. } => Some(question),
                Awaited::Leave(_) => None,
            });
        self.questions.extend(left);
        self.questions
            .sort_by(|one, other| (one.at, &one.call).cmp(&(other.at, &other.call)));
        self.refused
            .sort_by(|one, other| (one.at, &one.call).cmp(&(other.at, &other.call)));
    }
}
