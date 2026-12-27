use serde_json::json;
use wf::guard::{Advice, Answer, CommandLine, Example, Examples, Guard, Pattern};
use wf::report::BASH_TOOL;

use super::Seen;
use super::shared_command::SharedCommand;
use crate::call_failures::WorkedNext;
use crate::offered::counted;

pub const MARK: &str = include_str!("../mark.txt").trim_ascii_end();
const STANDS_FOR_WHAT_IS_NOT_SHOWN: char = '<';

pub fn for_a_person(what: &str) -> String {
    format!("{MARK} {what}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cue {
    Reads(Vec<String>),
    Commands(Vec<String>),
    FailedCheck(String),
    Unknown,
}

impl Cue {
    fn front_matter(&self) -> String {
        match self {
            Cue::Reads(files) => {
                let globs: Vec<String> = files.iter().map(|file| globset::escape(file)).collect();
                format!("reads = {}", json!(globs))
            }
            Cue::Commands(commands) => format!("commands = {}", json!(commands)),
            Cue::FailedCheck(check) => format!(
                "failed = {{ check = {}, output = {} }}",
                json!(check),
                json!(for_a_person(
                    "words the check prints whenever it fails this way"
                ))
            ),
            Cue::Unknown => {
                let words = for_a_person("words of a request that this is about");
                format!("words = {}", json!([words]))
            }
        }
    }
}

pub fn guide(seen: &Seen, cue: &Cue) -> String {
    let mut body = Vec::new();
    if let Some(failure) = &seen.failure {
        body.push(format!("What it says: {}", failure.says));
        body.extend(failure.worked_next.as_ref().map(|next| {
            format!(
                "What worked next in {}: {}",
                counted(next.sessions, "session"),
                next.call
            )
        }));
    }
    let wanted = if let Cue::Reads(files) = cue {
        body.push(format!(
            "Read together: {}",
            files
                .iter()
                .map(|file| format!("`{file}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        "what sessions look for in these files, so that they need not read them all"
    } else {
        "what to do in place of this, in under 200 words with the rest"
    };
    body.push(for_a_person(wanted));
    format!(
        "+++\ncue = {}\n{}\n+++\n\n{}\n",
        json!(format!("Many here {}.", seen.they_do)),
        cue.front_matter(),
        body.join("\n\n")
    )
}

pub fn check(seen: &Seen, runs: &str) -> String {
    let command = for_a_person(runs);
    format!(
        "use wf::{{MustRunTests, RunCheck, SignedDuration}};

pub fn check() -> RunCheck {{
    RunCheck {{
        name: String::from({:?}),
        command: vec![String::from({command:?})],
        time_limit: SignedDuration::from_mins(10),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    }}
}}
",
        seen.name_in_rust()
    )
}

pub fn body_of_a_guide(guide: &str) -> &str {
    guide.rsplit("+++\n").next().unwrap_or(guide)
}

pub fn description_of_a_tool(seen: &Seen) -> String {
    for_a_person(&format!(
        "what it answers and when to call it, for sessions that {}",
        seen.they_do
    ))
}

pub fn tool(seen: &Seen) -> String {
    let description = description_of_a_tool(seen);
    let answer = for_a_person("look the answer up here");
    format!(
        "use wf::{{Checkout, SessionTool, ToolFn, Value, json}};

pub fn tool() -> SessionTool {{
    SessionTool {{
        name: String::from({:?}),
        description: String::from({description:?}),
        input_schema: json!({{
            \"type\": \"object\",
            \"properties\": {{}},
            \"additionalProperties\": false
        }}),
        call: ToolFn::Anywhere(answer),
    }}
}}

fn answer(_: &Checkout<'_>, _: &Value) -> Result<String, String> {{
    Err(String::from({answer:?}))
}}
",
        seen.name_in_rust()
    )
}

pub fn job(seen: &Seen, command: Option<&str>) -> String {
    let command = command.map_or_else(
        || {
            for_a_person(&format!(
                "the command, which friction show {} gives and which holds a word that may be private",
                seen.name
            ))
        },
        |command| format!("`{command}`"),
    );
    format!(
        "# A job for {}\n\nThe command: {command}\n\nThe lines that declare it with `Factory::operator_job` are not here: its time limit and its memory must be measured first.\n",
        seen.name
    )
}

pub struct DraftedGuard {
    command: SharedCommand,
    advice: Advice,
    let_through: Option<String>,
    name: String,
}

impl DraftedGuard {
    pub fn new(seen: &Seen, command: SharedCommand, says: &str, next: &WorkedNext) -> DraftedGuard {
        let mut drafted = DraftedGuard {
            command,
            advice: Advice {
                reason: format!("This call fails here with: {says}"),
                instead: format!(
                    "Do what worked next in {}: {}",
                    counted(next.sessions, "session"),
                    next.call
                ),
            },
            let_through: None,
            name: seen.name_of_a_file(),
        };
        drafted.let_through = next
            .call
            .strip_prefix(BASH_TOOL)
            .and_then(|call| call.strip_prefix(": "))
            .filter(|call| !call.contains(STANDS_FOR_WHAT_IS_NOT_SHOWN))
            .filter(|call| drafted.refuses(call) == Some(false))
            .map(String::from);
        drafted
    }

    pub fn guard(&self) -> Guard {
        let args: Vec<&str> = self
            .command
            .args_in_order
            .iter()
            .map(String::as_str)
            .collect();
        Guard {
            name: self.name.clone(),
            stops: Pattern::Runs(vec![CommandLine::new(&self.command.program, &args)]),
            answer: Answer::Refuse,
            advice: self.advice.clone(),
            examples: Examples::default(),
            looks_again: None,
            follows_commands: None,
            after_the_call: None,
            at_git: None,
        }
    }

    pub fn advice_words(&self) -> usize {
        let Advice { reason, instead } = &self.advice;
        [reason, instead]
            .into_iter()
            .map(|said| said.split_whitespace().count())
            .sum()
    }

    fn refuses(&self, command: &str) -> Option<bool> {
        self.guard().matches_example(&Example::runs(command)).ok()
    }

    pub fn in_rust(&self) -> String {
        let shown = |word: &String| {
            if self.command.may_show(word) {
                word.clone()
            } else {
                for_a_person("a word all the failed calls have, which may be private")
            }
        };
        let program = shown(&self.command.program);
        let args: Vec<String> = self.command.args_in_order.iter().map(shown).collect();
        let stopped = self
            .command
            .words_if_public()
            .filter(|words| self.refuses(words) == Some(true))
            .unwrap_or_else(|| for_a_person("a command that it refuses"));
        let let_through = self
            .let_through
            .clone()
            .unwrap_or_else(|| for_a_person("a command close to it that works"));
        let Advice { reason, instead } = &self.advice;
        format!(
            "use wf::guard::{{Advice, Answer, CommandLine, Example, Examples, Guard, Pattern}};

pub fn guard() -> Guard {{
    Guard {{
        name: String::from({:?}),
        stops: Pattern::Runs(vec![CommandLine::new({program:?}, &{:?})]),
        answer: Answer::Refuse,
        advice: Advice {{
            reason: String::from({reason:?}),
            instead: String::from({instead:?}),
        }},
        examples: Examples {{
            stopped: vec![Example::runs({stopped:?})],
            let_through: vec![Example::runs({let_through:?})],
        }},
        looks_again: None,
        follows_commands: None,
        after_the_call: None,
        at_git: None,
    }}
}}
",
            self.name, args,
        )
    }
}
