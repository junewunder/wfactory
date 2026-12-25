pub(crate) mod branch_news;
pub(crate) mod checked_line;
mod claude_code;
mod codex;
pub(crate) mod hearing;
pub(crate) mod issue_news;
pub(crate) mod kept;
mod limits;
pub(crate) mod missing_tools;
pub(crate) mod reply;
pub(crate) mod standing;
pub(crate) mod still_held;

use std::path::{Path, PathBuf};

use os::Process;
use serde_json::{Map, Value};
use tracker::UnitId;

use crate::hand::Hand;

pub use self::limits::Limits;

const CLAUDE_PROCESS_VAR: &str = "CLAUDE_PID";
const CODEX_PROGRAM: &str = "codex";

const SENT_BY_A_PROGRAM: [&str; 4] = [
    "[T3 Code: ",
    "Delegated task node:",
    "<task-notification>",
    "<teammate-message",
];

pub fn sent_by_a_program(prompt: &str) -> bool {
    let prompt = prompt.trim_start();
    SENT_BY_A_PROGRAM
        .iter()
        .any(|start| prompt.starts_with(start))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, strum::Display)]
#[strum(serialize_all = "kebab-case")]
#[non_exhaustive]
pub enum App {
    ClaudeCode,
    Codex,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct WayBackToTools {
    pub after_a_loss: &'static str,
    pub to_be_asked_for_approval: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub app: App,
    pub session: String,
    pub subagent: Option<String>,
    pub folder: PathBuf,
    pub step: Option<Step>,
    pub moment: Moment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub unit: UnitId,
    pub attempt: u32,
    pub effect: i64,
}

#[derive(Debug, Clone, PartialEq, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Moment {
    SessionStarts(StartedBy),
    PromptSent { prompt: String },
    BeforeTool(Call),
    AfterTool { call: Call, ended: Ended },
    Stops { held_before: bool },
    SessionEnds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartedBy {
    New,
    Resumed,
    Compacted,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub id: Option<String>,
    pub tool: String,
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ended {
    Answered(Value),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Answer {
    Nothing,
    ForAgent(String),
    ForPerson(String),
    ForBoth { person: String, agent: String },
    Refusal(String),
}

pub type Concerns = fn(&Event, &StateDir) -> bool;

pub struct StateDir {
    given: Option<PathBuf>,
}

impl StateDir {
    pub(crate) fn given_as(given: Option<&Path>) -> StateDir {
        StateDir {
            given: given.map(Path::to_path_buf),
        }
    }

    pub fn find(&self) -> anyhow::Result<PathBuf> {
        crate::logging::state_dir(self.given.as_deref())
    }
}

#[derive(Clone, Copy)]
pub enum Handler {
    WithStore(fn(&Event, &mut Hand<'_>) -> anyhow::Result<Answer>),
    WithoutStore(fn(&Event, &Hand<'_, ()>) -> anyhow::Result<Answer>),
}

impl Handler {
    pub(crate) fn call(self, event: &Event, hand: Hand<'_, ()>) -> anyhow::Result<Answer> {
        match self {
            Handler::WithStore(run) => {
                hand.with_a_store_whose_move_is_an_error(|hand| run(event, hand))
            }
            Handler::WithoutStore(run) => run(event, &hand),
        }
    }
}

impl App {
    pub(crate) fn call_that_runs(self, command: &str) -> Call {
        match self {
            App::ClaudeCode => claude_code::call_that_runs(command),
            App::Codex => codex::call_that_runs(command),
        }
    }

    pub(crate) fn call_that_edits(self, file: &Path) -> Call {
        match self {
            App::ClaudeCode => claude_code::call_that_edits(file),
            App::Codex => codex::call_that_edits(file),
        }
    }

    pub fn shell_command(self, call: &Call) -> Option<&str> {
        match self {
            App::ClaudeCode => claude_code::shell_command(call),
            App::Codex => codex::shell_command(call),
        }
    }

    pub(crate) fn what_makes_it_the_same_call(self, call: &Call) -> Value {
        match self {
            App::ClaudeCode => claude_code::what_makes_it_the_same_call(call),
            App::Codex => codex::what_makes_it_the_same_call(call),
        }
    }

    pub fn leaves_its_command_running(self, call: &Call, ended: &Ended) -> bool {
        match self {
            App::ClaudeCode => claude_code::leaves_its_command_running(call, ended),
            App::Codex => false,
        }
    }

    pub(crate) fn only_reads(self, call: &Call) -> bool {
        match self {
            App::ClaudeCode => claude_code::only_reads(call),
            App::Codex => codex::only_reads(call),
        }
    }

    pub(crate) fn way_back_to_its_tools(self) -> Option<WayBackToTools> {
        match self {
            App::ClaudeCode => Some(claude_code::WAY_BACK_TO_ITS_TOOLS),
            App::Codex => None,
        }
    }

    pub(crate) fn shows_the_person_a_line_at_a_stop(self) -> bool {
        match self {
            App::ClaudeCode | App::Codex => true,
        }
    }

    pub fn edited_files(self, call: &Call) -> Vec<&Path> {
        match self {
            App::ClaudeCode => claude_code::edited_file(call).into_iter().collect(),
            App::Codex => codex::edited_files(call),
        }
    }

    pub fn removed_files(self, call: &Call) -> Vec<&Path> {
        match self {
            App::ClaudeCode => Vec::new(),
            App::Codex => codex::removed_files(call),
        }
    }

    pub fn session_process(self) -> Option<Process> {
        match self {
            App::ClaudeCode => std::env::var(CLAUDE_PROCESS_VAR)
                .ok()
                .and_then(|pid| pid.parse().ok())
                .and_then(Process::running),
            App::Codex => Process::nearest_ancestor_named(CODEX_PROGRAM),
        }
    }

    pub(crate) fn process_running_this_command() -> Option<Process> {
        let claude = App::ClaudeCode.session_process();
        Process::nearest_ancestor(|name, pid| {
            name == CODEX_PROGRAM || claude.is_some_and(|claude| claude.pid == pid)
        })
        .or(claude)
    }

    pub(crate) fn reply_that_says_nothing(self) -> Option<Value> {
        match self {
            App::ClaudeCode => None,
            App::Codex => Some(Value::Object(Map::new())),
        }
    }

    pub fn read_file(self, call: &Call) -> Option<&Path> {
        match self {
            App::ClaudeCode => claude_code::read_file(call),
            App::Codex => None,
        }
    }

    pub fn has_a_tool_that_changes_no_file(self, call: &Call) -> bool {
        match self {
            App::ClaudeCode => claude_code::changes_no_file(call),
            App::Codex => codex::changes_no_file(call),
        }
    }
}

impl Step {
    pub(crate) fn of_this_process() -> Option<Step> {
        fn number<N: std::str::FromStr>(name: &str) -> Option<N> {
            std::env::var(name).ok()?.parse().ok()
        }
        Some(Step {
            unit: UnitId(number(lane::WF_UNIT)?),
            attempt: number(lane::WF_ATTEMPT)?,
            effect: number(lane::WF_EFFECT)?,
        })
    }
}

impl Event {
    pub(crate) fn read(app: App, input: &[u8], step: Option<Step>) -> Option<Event> {
        match app {
            App::ClaudeCode => claude_code::event(input, step),
            App::Codex => codex::event(input, step),
        }
    }

    pub(crate) fn reply(&self, answers: &[Answer]) -> Option<Value> {
        let heard = Heard::of(answers, &self.moment);
        match self.app {
            App::ClaudeCode => claude_code::reply(&self.moment, &heard),
            App::Codex => codex::reply(&self.moment, &heard),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Heard {
    for_agent: Vec<String>,
    for_person: Vec<String>,
    refusals: Vec<String>,
}

impl Heard {
    fn of(answers: &[Answer], moment: &Moment) -> Heard {
        let mut heard = Heard::default();
        for answer in answers {
            heard.add(answer, moment);
        }
        heard
    }

    fn add(&mut self, answer: &Answer, moment: &Moment) {
        match (answer, moment) {
            (Answer::Nothing, _) | (_, Moment::SessionEnds) => {}
            (Answer::ForAgent(blank) | Answer::ForPerson(blank), _) if blank.trim().is_empty() => {}
            (Answer::ForBoth { person, agent }, _) => {
                self.add(&Answer::ForPerson(person.clone()), moment);
                self.add(&Answer::ForAgent(agent.clone()), moment);
            }
            (Answer::ForPerson(line), _) => self.for_person.push(line.clone()),
            (_, Moment::Stops { held_before: true }) => {}
            (Answer::ForAgent(text), Moment::Stops { .. }) => self.refusals.push(text.clone()),
            (Answer::Refusal(why), Moment::SessionStarts(_)) => {
                self.for_agent.push(why.clone());
            }
            (Answer::ForAgent(text), _) => self.for_agent.push(text.clone()),
            (Answer::Refusal(why), _) => self.refusals.push(why.clone()),
        }
    }
}
