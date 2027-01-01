pub(crate) mod branch_news;
pub(crate) mod checked_line;
mod claude_code;
pub(crate) mod codex;
mod copilot;
mod cursor;
mod gemini;
pub(crate) mod hearing;
pub(crate) mod hidden_by_a_pipe;
mod in_claude_codes_words;
pub(crate) mod issue_news;
pub(crate) mod job_ended;
pub(crate) mod kept;
pub(crate) mod left_unchecked;
mod limits;
pub(crate) mod made_by_hand;
pub(crate) mod missing_tools;
pub(crate) mod reply;
pub(crate) mod standing;
pub(crate) mod state_not_opened;
pub(crate) mod still_held;
pub(crate) mod stop_held_again;
pub(crate) mod told;
pub(crate) mod tools_heard;
pub(crate) mod unread;
pub(crate) mod untold;
pub(crate) mod warning;
pub(crate) mod which_build;

use std::path::{Path, PathBuf};

use os::Process;
use serde_json::{Map, Value};
use tracker::UnitId;

use crate::hand::Hand;
use crate::report::shell::command_only_reads;

pub use self::kept::KeptForSession;
pub use self::limits::Limits;
use self::stop_held_again::StopHeldAgain;
use self::told::{Heard, Told};

pub use self::made_by_hand::NAME as WHAT_WF_ALREADY_HAS;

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
    Copilot,
    Cursor,
    Gemini,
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
    pub permission_mode: Option<String>,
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
    PromptSent {
        prompt: String,
    },
    BeforeTool(Call),
    AfterTool {
        call: Call,
        ended: Ended,
    },
    Stops {
        held_before: bool,
        still_running: Option<Vec<String>>,
    },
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub(crate) enum CallEnd {
    Succeeded,
    Failed,
    NotTold,
}

#[derive(Debug, Clone, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Answer {
    Nothing,
    ForAgent(String),
    ForPerson(String),
    ForBoth { person: String, agent: String },
    Refusal(String),
    Ask(String),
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
    WithoutStoreAndHearsRefusals {
        answers: fn(&Event, &Hand<'_, ()>) -> anyhow::Result<Answer>,
        call_was_refused: fn(&Event, &Hand<'_, ()>) -> anyhow::Result<()>,
    },
}

impl Handler {
    pub(crate) fn call(self, event: &Event, hand: Hand<'_, ()>) -> anyhow::Result<Answer> {
        match self {
            Handler::WithStore(run) => {
                hand.with_a_store_whose_move_is_an_error(|hand| run(event, hand))
            }
            Handler::WithoutStore(run)
            | Handler::WithoutStoreAndHearsRefusals { answers: run, .. } => run(event, &hand),
        }
    }

    pub(crate) fn hears_that_the_call_was_refused(
        self,
        event: &Event,
        hand: &Hand<'_, ()>,
    ) -> anyhow::Result<()> {
        match self {
            Handler::WithStore(_) | Handler::WithoutStore(_) => Ok(()),
            Handler::WithoutStoreAndHearsRefusals {
                call_was_refused, ..
            } => call_was_refused(event, hand),
        }
    }
}

impl App {
    pub(crate) fn that_sent(self, input: &[u8]) -> App {
        match self {
            App::ClaudeCode if cursor::sent(input) => App::Cursor,
            App::ClaudeCode if copilot::sent(input) => App::Copilot,
            asked => asked,
        }
    }

    pub(crate) fn call_that_runs(self, command: &str) -> Call {
        match self {
            App::ClaudeCode | App::Copilot | App::Cursor | App::Gemini => {
                claude_code::call_that_runs(command)
            }
            App::Codex => codex::call_that_runs(command),
        }
    }

    pub(crate) fn call_that_edits(self, file: &Path) -> Call {
        match self {
            App::ClaudeCode | App::Copilot | App::Cursor | App::Gemini => {
                claude_code::call_that_edits(file)
            }
            App::Codex => codex::call_that_edits(file),
        }
    }

    pub fn shell_command(self, call: &Call) -> Option<&str> {
        match self {
            App::ClaudeCode | App::Copilot | App::Cursor | App::Gemini => {
                claude_code::shell_command(call)
            }
            App::Codex => codex::shell_command(call),
        }
    }

    pub(crate) fn what_makes_it_the_same_call(self, call: &Call) -> Value {
        match self {
            App::ClaudeCode | App::Copilot | App::Cursor | App::Gemini => {
                claude_code::what_makes_it_the_same_call(call)
            }
            App::Codex => codex::what_makes_it_the_same_call(call),
        }
    }

    pub fn leaves_its_command_running(self, call: &Call, ended: &Ended) -> bool {
        match self {
            App::ClaudeCode | App::Copilot | App::Cursor | App::Gemini => {
                claude_code::leaves_its_command_running(call, ended)
            }
            App::Codex => false,
        }
    }

    pub(crate) fn task_left_running(self, ended: &Ended) -> Option<&str> {
        match self {
            App::ClaudeCode | App::Copilot | App::Cursor | App::Gemini => {
                claude_code::task_left_running(ended)
            }
            App::Codex => None,
        }
    }

    pub(crate) fn tasks_told_ended(self, moment: &Moment) -> Vec<&str> {
        match self {
            App::ClaudeCode | App::Copilot | App::Cursor | App::Gemini => {
                claude_code::tasks_told_ended(moment)
            }
            App::Codex => Vec::new(),
        }
    }

    pub(crate) fn how_it_ended(self, call: &Call, ended: &Ended) -> CallEnd {
        let Ended::Answered(answer) = ended else {
            return CallEnd::Failed;
        };
        if self.leaves_its_command_running(call, ended) {
            return CallEnd::NotTold;
        }
        let code = match self {
            App::ClaudeCode | App::Copilot => None,
            App::Codex => match (codex::exit_code(answer), codex::shell_command(call)) {
                (None, Some(_)) => return CallEnd::NotTold,
                (code, _) => code,
            },
            App::Cursor => answer["exitCode"].as_i64(),
            App::Gemini => gemini::exit_code(answer),
        };
        match code {
            None | Some(0) => CallEnd::Succeeded,
            Some(_) => CallEnd::Failed,
        }
    }

    pub(crate) fn printed(self, ended: &Ended) -> Option<String> {
        let Ended::Answered(answer) = ended else {
            return None;
        };
        match self {
            App::ClaudeCode | App::Cursor => claude_code::printed(answer),
            App::Codex => codex::printed(answer),
            App::Copilot => copilot::printed(answer),
            App::Gemini => gemini::printed(answer),
        }
    }

    fn shows_a_person_the_prompt_a_hook_asks_for_in(self, permission_mode: Option<&str>) -> bool {
        match self {
            App::ClaudeCode => {
                permission_mode.is_some_and(|mode| claude_code::ASKS_A_PERSON_IN.contains(&mode))
            }
            App::Codex | App::Copilot | App::Cursor | App::Gemini => false,
        }
    }

    pub(crate) fn only_reads(self, call: &Call) -> bool {
        match self {
            App::ClaudeCode | App::Copilot | App::Cursor | App::Gemini => {
                claude_code::only_reads(call)
            }
            App::Codex => codex::only_reads(call),
        }
    }

    pub(crate) fn way_back_to_its_tools(self) -> Option<WayBackToTools> {
        match self {
            App::ClaudeCode => Some(claude_code::WAY_BACK_TO_ITS_TOOLS),
            App::Codex | App::Copilot | App::Cursor | App::Gemini => None,
        }
    }

    pub(crate) fn shows_the_person_a_line_at_a_stop(self) -> bool {
        match self {
            App::ClaudeCode | App::Codex | App::Copilot | App::Gemini => true,
            App::Cursor => false,
        }
    }

    pub fn edited_files(self, call: &Call) -> Vec<&Path> {
        match self {
            App::ClaudeCode | App::Gemini => claude_code::edited_file(call).into_iter().collect(),
            App::Codex => codex::edited_files(call),
            App::Copilot => claude_code::edited_file(call)
                .into_iter()
                .chain(codex::edited_files(call))
                .collect(),
            App::Cursor => claude_code::edited_file(call)
                .into_iter()
                .chain(cursor::deleted_file(call))
                .collect(),
        }
    }

    pub(crate) fn written_text(self, call: &Call) -> Vec<String> {
        codex::added_by_the_patch_of(call)
            .into_iter()
            .chain(claude_code::written_text(call))
            .collect()
    }

    pub fn removed_files(self, call: &Call) -> Vec<&Path> {
        match self {
            App::ClaudeCode | App::Gemini => Vec::new(),
            App::Codex | App::Copilot => codex::removed_files(call),
            App::Cursor => cursor::deleted_file(call).into_iter().collect(),
        }
    }

    pub fn session_process(self) -> Option<Process> {
        match self {
            App::ClaudeCode => std::env::var(CLAUDE_PROCESS_VAR)
                .ok()
                .and_then(|pid| pid.parse().ok())
                .and_then(Process::running),
            App::Codex => Process::nearest_ancestor_named(CODEX_PROGRAM),
            App::Copilot | App::Cursor | App::Gemini => None,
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
            App::ClaudeCode | App::Copilot | App::Cursor | App::Gemini => None,
            App::Codex => Some(Value::Object(Map::new())),
        }
    }

    pub fn read_file(self, call: &Call) -> Option<&Path> {
        match self {
            App::ClaudeCode | App::Copilot | App::Cursor | App::Gemini => {
                claude_code::read_file(call)
            }
            App::Codex => None,
        }
    }

    pub fn may_change_files(self, call: &Call) -> bool {
        match self.shell_command(call) {
            Some(command) => !command_only_reads(command),
            None => !self.has_a_tool_that_changes_no_file(call),
        }
    }

    pub fn has_a_tool_that_changes_no_file(self, call: &Call) -> bool {
        match self {
            App::ClaudeCode | App::Copilot | App::Cursor | App::Gemini => {
                claude_code::changes_no_file(call)
            }
            App::Codex => codex::changes_no_file(call),
        }
    }
}

pub(crate) fn is_of_an_asked_reviewer() -> bool {
    std::env::var_os(lane::WF_REVIEW).is_some()
}

pub(crate) fn is_of_a_session_wf_started() -> bool {
    std::env::var_os(lane::WF_UNIT).is_some() || is_of_an_asked_reviewer()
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

impl Moment {
    fn call(&self) -> Option<&Call> {
        match self {
            Moment::BeforeTool(call) | Moment::AfterTool { call, .. } => Some(call),
            _ => None,
        }
    }

    fn with_its_call(self, put: impl FnOnce(Call) -> Call) -> Moment {
        match self {
            Moment::BeforeTool(call) => Moment::BeforeTool(put(call)),
            Moment::AfterTool { call, ended } => Moment::AfterTool {
                call: put(call),
                ended,
            },
            other => other,
        }
    }
}

impl Event {
    pub(crate) fn is_about_a_command(&self) -> bool {
        self.moment
            .call()
            .is_some_and(|call| self.app.shell_command(call).is_some())
    }

    pub(crate) fn read(asked_as: App, input: &[u8], step: Option<Step>) -> Option<Event> {
        match asked_as.that_sent(input) {
            App::ClaudeCode => claude_code::event(input, step),
            App::Codex => codex::event(input, step),
            App::Copilot => copilot::event(input, step),
            App::Cursor => cursor::event(input, step),
            App::Gemini => gemini::event(input, step),
        }
    }

    pub(crate) fn can_ask_a_person(&self) -> bool {
        self.step.is_none()
            && !is_of_an_asked_reviewer()
            && self
                .app
                .shows_a_person_the_prompt_a_hook_asks_for_in(self.permission_mode.as_deref())
    }

    fn asks_a_person_by(&self, answer: &Answer) -> bool {
        matches!(answer, Answer::Ask(_))
            && matches!(self.moment, Moment::BeforeTool(_))
            && self.can_ask_a_person()
    }

    pub(crate) fn is_refused_by(&self, answers: &[Answer]) -> bool {
        answers.iter().any(|answer| match answer {
            Answer::Refusal(_) => true,
            Answer::Ask(_) => !self.asks_a_person_by(answer),
            Answer::Nothing
            | Answer::ForAgent(_)
            | Answer::ForPerson(_)
            | Answer::ForBoth { .. } => false,
        })
    }

    pub fn ends_every_call_of(&self, subagent: Option<&str>) -> bool {
        match self.moment {
            Moment::SessionStarts(StartedBy::New | StartedBy::Resumed) | Moment::SessionEnds => {
                true
            }
            Moment::Stops { .. } | Moment::PromptSent { .. } => {
                self.subagent.as_deref() == subagent
            }
            Moment::SessionStarts(StartedBy::Compacted)
            | Moment::BeforeTool(_)
            | Moment::AfterTool { .. } => false,
        }
    }

    pub fn agent_can_be_told_now(&self) -> bool {
        self.tell(&[Answer::ForAgent(String::from("a word"))])
            .reply
            .is_some()
    }

    pub(crate) fn tell(&self, answers: &[Answer]) -> Told {
        self.tell_at_a_stop(answers, StopHeldAgain::No)
    }

    pub(crate) fn tell_at_a_stop(&self, answers: &[Answer], held_again: StopHeldAgain) -> Told {
        let heard = Heard::of(answers, self, held_again);
        match self.app {
            App::ClaudeCode => Told::all_in(claude_code::reply(&self.moment, &heard)),
            App::Codex => Told::all_in(codex::reply(&self.moment, &heard)),
            App::Copilot => copilot::tell(&self.moment, &heard),
            App::Cursor => cursor::tell(&self.moment, &heard),
            App::Gemini => gemini::tell(&self.moment, &heard),
        }
    }
}

impl Heard {
    fn of(answers: &[Answer], event: &Event, held_again: StopHeldAgain) -> Heard {
        let mut heard = Heard::default();
        for answer in answers {
            match answer {
                Answer::Refusal(why)
                    if held_again == StopHeldAgain::Yes
                        && matches!(event.moment, Moment::Stops { .. }) =>
                {
                    heard.refusals.push(why.clone());
                }
                Answer::Ask(why) if event.asks_a_person_by(answer) => heard.asks.push(why.clone()),
                answer => heard.add(answer, &event.moment),
            }
        }
        if !heard.refusals.is_empty() {
            heard.refusals.append(&mut heard.asks);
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
            (
                _,
                Moment::Stops {
                    held_before: true, ..
                },
            ) => {}
            (Answer::ForAgent(text), Moment::Stops { .. }) => self.refusals.push(text.clone()),
            (Answer::Refusal(why) | Answer::Ask(why), Moment::SessionStarts(_)) => {
                self.for_agent.push(why.clone());
            }
            (Answer::ForAgent(text), _) => self.for_agent.push(text.clone()),
            (Answer::Refusal(why) | Answer::Ask(why), _) => self.refusals.push(why.clone()),
        }
    }
}

#[cfg(test)]
mod tests;
