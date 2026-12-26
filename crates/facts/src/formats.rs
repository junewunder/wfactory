use std::collections::{BTreeMap, BTreeSet, HashSet};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::line::{Assistant, Line, Usage, User, is_a_kind_of_block_read_here};
use crate::read::Seen;
use crate::reading::CLAUDE_CODE;

pub const NAME_LIMIT_CHARS: usize = 40;
const NO_KIND: &str = "type";
const ANOTHER_SHAPE: &str = "known-shape";
const MODEL: &str = "assistant.message.model";
const USAGE: &str = "assistant.message.usage";
const INPUT_TOKENS: &str = "assistant.message.usage.input_tokens";
const OUTPUT_TOKENS: &str = "assistant.message.usage.output_tokens";
const CONTENT: &str = "assistant.message.content";
const CALL: &str = "assistant.tool_use";
const CALL_ID: &str = "assistant.tool_use.id";
const COMMAND: &str = "assistant.Bash.input.command";
const RESULT: &str = "user.tool_result";
const ANSWERED_ID: &str = "user.tool_result.tool_use_id";
const ANSWERED_CALL: &str = "user.tool_result.tool_use";
const ALL_FROM_CALLS: [Fact; 4] = [Fact::Calls, Fact::FailedCalls, Fact::Edits, Fact::Checks];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fact {
    Models,
    Times,
    Calls,
    FailedCalls,
    Edits,
    Checks,
    Tokens,
    Ended,
}

impl std::fmt::Display for Fact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Fact::Models => "models",
            Fact::Times => "times",
            Fact::Calls => "calls",
            Fact::FailedCalls => "failed calls",
            Fact::Edits => "edits",
            Fact::Checks => "checks",
            Fact::Tokens => "tokens",
            Fact::Ended => "ended",
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Format {
    pub version: Option<String>,
    pub new_kinds_of_line: BTreeMap<String, u64>,
    pub new_kinds_of_block: BTreeMap<String, u64>,
    pub lines_without_a_field: BTreeMap<String, u64>,
    pub unreadable_lines: u64,
    pub unknown: BTreeSet<Fact>,
}

fn add(into: &mut BTreeMap<String, u64>, from: BTreeMap<String, u64>) {
    for (name, times) in from {
        *into.entry(name).or_default() += times;
    }
}

impl Format {
    pub(crate) fn is_understood(&self) -> bool {
        self.new_kinds_of_line.is_empty()
            && self.new_kinds_of_block.is_empty()
            && self.lines_without_a_field.is_empty()
            && self.unreadable_lines == 0
    }

    pub(crate) fn add(&mut self, other: Format) {
        add(&mut self.new_kinds_of_line, other.new_kinds_of_line);
        add(&mut self.new_kinds_of_block, other.new_kinds_of_block);
        add(&mut self.lines_without_a_field, other.lines_without_a_field);
        self.unreadable_lines += other.unreadable_lines;
        self.unknown.extend(other.unknown);
    }

    pub(crate) fn in_words(&self) -> String {
        let counted = |what: &str, names: &BTreeMap<String, u64>| -> Vec<String> {
            names
                .iter()
                .map(|(name, times)| format!("{what} {name} ({times})"))
                .collect()
        };
        let mut words = counted("line", &self.new_kinds_of_line);
        words.extend(counted("block", &self.new_kinds_of_block));
        words.extend(counted("no", &self.lines_without_a_field));
        if self.unreadable_lines > 0 {
            words.push(format!("unreadable lines ({})", self.unreadable_lines));
        }
        if words.is_empty() {
            return String::from("nothing");
        }
        words.join(", ")
    }
}

pub(crate) fn versions_in_words<'a>(versions: impl Iterator<Item = Option<&'a str>>) -> String {
    versions
        .map(|version| version.unwrap_or("of an unknown version"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn versions_by_name<'a>(
    formats: impl IntoIterator<Item = &'a Format>,
) -> BTreeSet<Option<&'a str>> {
    formats
        .into_iter()
        .map(|format| format.version.as_deref())
        .collect()
}

pub(crate) fn versions_not_read<'a>(formats: impl IntoIterator<Item = &'a Format>) -> String {
    format!(
        "{CLAUDE_CODE} {}",
        versions_in_words(versions_by_name(formats).into_iter())
    )
}

fn shown(name: &str) -> String {
    name.chars()
        .take(NAME_LIMIT_CHARS)
        .map(|letter| match letter {
            '-' | '_' | '.' => letter,
            letter if letter.is_ascii_alphanumeric() => letter,
            _ => '?',
        })
        .collect()
}

pub(crate) enum NotUnderstood {
    Unreadable,
    NewLine {
        kind: String,
        version: Option<String>,
        looks_like_a_turn: bool,
    },
    NewBlocks {
        version: Option<String>,
        kinds: Vec<String>,
    },
    WithoutAField(WithoutAField),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndTold {
    AsFarAsRead,
    NotRead,
}

pub(crate) struct WithoutAField {
    kind: String,
    lacks: BTreeSet<&'static str>,
    version: Option<String>,
    by_subagent: bool,
    has_no_kind_but_looks_like_a_turn: bool,
    at: Option<Timestamp>,
}

fn looks_like_a_turn(line: &Value) -> bool {
    let message = &line["message"];
    message.is_object()
        && line["isSidechain"] != true
        && message["role"]
            .as_str()
            .is_none_or(|role| role == "assistant")
}

fn blocks(line: &Value) -> impl Iterator<Item = &Value> {
    line["message"]["content"].as_array().into_iter().flatten()
}

fn version_of(line: &Value) -> Option<String> {
    line["version"].as_str().map(shown)
}

fn time_of(line: &Value) -> Option<Timestamp> {
    line["timestamp"].as_str()?.parse().ok()
}

fn lacked_by(kind: &str, line: &Value) -> BTreeSet<&'static str> {
    let mut lacks = BTreeSet::new();
    let mut needs = |is_there: bool, field| {
        if !is_there {
            lacks.insert(field);
        }
    };
    needs(line["uuid"].is_string(), "uuid");
    needs(line["sessionId"].is_string(), "sessionId");
    needs(time_of(line).is_some(), "timestamp");
    match kind {
        "user" | "assistant" => {
            let content = &line["message"]["content"];
            needs(content.is_string() || content.is_array(), "message.content");
            for block in blocks(line) {
                match block["type"].as_str() {
                    None => needs(false, "message.content.type"),
                    Some("text") => needs(block["text"].is_string(), "text.text"),
                    Some("tool_use") => {
                        needs(block["name"].is_string(), "tool_use.name");
                        needs(block.get("input").is_some(), "tool_use.input");
                    }
                    Some(_) => {}
                }
            }
        }
        "attachment" => needs(line["attachment"]["type"].is_string(), "attachment.type"),
        _ => {}
    }
    if lacks.is_empty() {
        lacks.insert(ANOTHER_SHAPE);
    }
    lacks
}

impl NotUnderstood {
    pub(crate) fn in_line(line: &[u8]) -> NotUnderstood {
        let Ok(line) = serde_json::from_slice::<Value>(line) else {
            return NotUnderstood::Unreadable;
        };
        let without = |kind: &str, lacks| {
            NotUnderstood::WithoutAField(WithoutAField {
                kind: kind.to_owned(),
                lacks,
                version: version_of(&line),
                by_subagent: line["isSidechain"] == true,
                has_no_kind_but_looks_like_a_turn: line["type"].is_null()
                    && looks_like_a_turn(&line),
                at: time_of(&line),
            })
        };
        match line["type"].as_str() {
            None => without("line", BTreeSet::from([NO_KIND])),
            Some(kind @ ("user" | "assistant" | "attachment" | "system")) => {
                without(kind, lacked_by(kind, &line))
            }
            Some(kind) => NotUnderstood::NewLine {
                kind: shown(kind),
                version: version_of(&line),
                looks_like_a_turn: looks_like_a_turn(&line),
            },
        }
    }

    pub(crate) fn in_blocks_of(line: &[u8]) -> NotUnderstood {
        let line = serde_json::from_slice::<Value>(line).unwrap_or_default();
        let of = line["type"].as_str().unwrap_or_default();
        NotUnderstood::NewBlocks {
            version: version_of(&line),
            kinds: blocks(&line)
                .filter_map(|block| block["type"].as_str())
                .filter(|kind| !is_a_kind_of_block_read_here(kind))
                .map(|kind| format!("{of}.{}", shown(kind)))
                .collect(),
        }
    }

    pub(crate) fn at_in_the_session(&self) -> Option<Timestamp> {
        match self {
            NotUnderstood::WithoutAField(line) if !line.by_subagent => line.at,
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Tally {
    format: Format,
    reply: Option<String>,
    reply_with_a_call: Option<String>,
    stopped_without_a_call: HashSet<String>,
    assistant_lines: u64,
    turns: u64,
    turns_with_a_model: u64,
    turns_with_tokens: u64,
    calls: u64,
    results: u64,
    calls_not_read: bool,
    calls_missing: bool,
    calls_and_results_not_matched: bool,
    commands_not_read: bool,
    went_on_after_a_call: bool,
    results_not_read: bool,
    assistant_lines_not_read: bool,
    a_turn_not_read: bool,
    times_not_read: bool,
}

impl Tally {
    fn lacks(&mut self, field: &str, times: u64) {
        let lacking = &mut self.format.lines_without_a_field;
        *lacking.entry(field.to_owned()).or_default() += times;
    }

    fn assistant(&mut self, line: &Assistant) {
        self.assistant_lines += 1;
        if line.is_a_provider_error() || !line.is_a_turn() {
            return;
        }
        self.turns += 1;
        let reply = line.reply().map(str::to_owned);
        self.went_on_after_a_call |= self.calls > 0 && self.reply != reply;
        self.reply = reply;
        if line.model().is_some() {
            self.turns_with_a_model += 1;
        } else {
            self.lacks(MODEL, 1);
        }
        self.tokens(line.usage());
        if line.says_nothing() {
            self.lacks(CONTENT, 1);
        }
        self.calls_missing |= line.says_nothing() || line.has_a_new_kind_of_block();
        self.call_it_stopped_for(line);
    }

    fn tokens(&mut self, used: Option<&Usage>) {
        let Some(used) = used else {
            return self.lacks(USAGE, 1);
        };
        let lacking = [
            (used.input_tokens, INPUT_TOKENS),
            (used.output_tokens, OUTPUT_TOKENS),
        ]
        .into_iter()
        .filter(|(tokens, _)| tokens.is_none());
        let mut has_both = true;
        for (_, field) in lacking {
            has_both = false;
            self.lacks(field, 1);
        }
        self.turns_with_tokens += u64::from(has_both);
    }

    fn call_it_stopped_for(&mut self, line: &Assistant) {
        let has_a_call = line.calls_made().next().is_some();
        let Some(reply) = line.reply() else {
            if line.stopped_for_a_call() && !has_a_call {
                self.calls_missing = true;
                self.lacks(CALL, 1);
            }
            return;
        };
        if has_a_call {
            self.stopped_without_a_call.remove(reply);
            self.reply_with_a_call = Some(reply.to_owned());
        } else if line.stopped_for_a_call() && self.reply_with_a_call.as_deref() != Some(reply) {
            self.stopped_without_a_call.insert(reply.to_owned());
        }
    }

    fn judged(mut self, end_is_read: bool) -> Format {
        let stopped_without_a_call = self.stopped_without_a_call.len() as u64;
        if stopped_without_a_call > 0 {
            self.calls_missing = true;
            self.lacks(CALL, stopped_without_a_call);
        }
        let no_result_is_read = self.results == 0 && self.went_on_after_a_call;
        if no_result_is_read {
            self.lacks(RESULT, self.calls);
        }
        let no_turn_is_read =
            self.assistant_lines == 0 && (self.a_turn_not_read || self.assistant_lines_not_read);
        let mut format = self.format;
        let mut distrust = |facts: &[Fact], is_unknown: bool| {
            if is_unknown {
                format.unknown.extend(facts);
            }
        };
        distrust(
            &ALL_FROM_CALLS,
            no_turn_is_read
                || self.assistant_lines_not_read
                || self.calls_not_read
                || (self.calls == 0 && self.calls_missing),
        );
        distrust(&[Fact::FailedCalls, Fact::Checks], self.results_not_read);
        distrust(&[Fact::FailedCalls], no_result_is_read);
        distrust(&[Fact::Checks], self.calls_and_results_not_matched);
        distrust(&[Fact::Edits, Fact::Checks], self.commands_not_read);
        distrust(
            &[Fact::Models],
            no_turn_is_read || (self.turns > 0 && self.turns_with_a_model == 0),
        );
        distrust(
            &[Fact::Tokens],
            no_turn_is_read
                || self.assistant_lines_not_read
                || (self.turns > 0 && self.turns_with_tokens == 0),
        );
        distrust(&[Fact::Times], self.times_not_read);
        distrust(&[Fact::Ended], !end_is_read);
        format
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WithoutACommand {
    call: Option<String>,
    tally: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Formats {
    tallies: Vec<Tally>,
    now: usize,
    calls: HashSet<String>,
    without_a_command: Vec<WithoutACommand>,
    answered_in: Option<String>,
    end_not_read_in: Option<usize>,
}

impl Formats {
    fn now(&mut self) -> &mut Tally {
        if self.tallies.is_empty() {
            self.tallies.push(Tally::default());
        }
        &mut self.tallies[self.now]
    }

    fn turn_to(&mut self, version: Option<&str>) {
        let Some(version) = version.map(shown) else {
            return;
        };
        let now = &mut self.now().format.version;
        if now.as_ref() == Some(&version) {
            return;
        }
        if now.is_none() {
            *now = Some(version);
            return;
        }
        let known = self
            .tallies
            .iter()
            .position(|tally| tally.format.version.as_ref() == Some(&version));
        self.now = known.unwrap_or_else(|| {
            self.tallies.push(Tally::default());
            self.tallies.len() - 1
        });
        self.now().format.version = Some(version);
    }

    pub(crate) fn see(&mut self, seen: &Seen) -> EndTold {
        match seen {
            Seen::Line(line) => self.line(line),
            Seen::NotUnderstood(what) => self.not_understood(what),
        }
    }

    fn line(&mut self, line: &Line) -> EndTold {
        let Some(head) = line.head() else {
            return EndTold::AsFarAsRead;
        };
        self.turn_to(head.version.as_deref());
        if head.is_sidechain {
            return EndTold::AsFarAsRead;
        }
        match line {
            Line::Assistant(assistant) => self.assistant(assistant),
            Line::User(user) => self.user(user),
            _ => EndTold::AsFarAsRead,
        }
    }

    fn assistant(&mut self, line: &Assistant) -> EndTold {
        self.now().assistant(line);
        if line.is_a_provider_error() || !line.is_a_turn() {
            return EndTold::AsFarAsRead;
        }
        for call in line.calls_made() {
            self.now().calls += 1;
            if let Some(id) = call.id {
                self.calls.insert(id.to_owned());
            } else {
                self.now().calls_and_results_not_matched = true;
                self.now().lacks(CALL_ID, 1);
            }
            if call.is_a_shell_call_without_a_command {
                self.without_a_command.push(WithoutACommand {
                    call: call.id.map(str::to_owned),
                    tally: self.now,
                });
            }
        }
        let is_the_reply_that_answered =
            self.answered_in.is_some() && self.answered_in.as_deref() == line.reply();
        if line.has_words_or_calls() {
            self.answered_in = line.reply().map(str::to_owned);
        } else if line.ends_the_turn()
            && !is_the_reply_that_answered
            && (line.says_nothing() || line.has_a_new_kind_of_block())
        {
            return EndTold::NotRead;
        }
        EndTold::AsFarAsRead
    }

    fn user(&mut self, user: &User) -> EndTold {
        let mut told = EndTold::AsFarAsRead;
        if user.holds_only_new_kinds_of_block() {
            told = EndTold::NotRead;
        }
        for answered in user.answers() {
            let a_call_was_read = self.tallies.iter().any(|tally| tally.calls > 0);
            let its_call_was_read = match &answered.call {
                Some(call) => self.calls.contains(call),
                None => a_call_was_read,
            };
            if answered.refused && answered.call.is_some() {
                self.without_a_command
                    .retain(|without| without.call != answered.call);
            }
            let now = self.now();
            now.results += 1;
            if answered.call.is_none() {
                now.calls_and_results_not_matched = true;
                now.lacks(ANSWERED_ID, 1);
                told = EndTold::NotRead;
            }
            if !its_call_was_read {
                now.calls_not_read = true;
                now.a_turn_not_read = true;
                now.lacks(ANSWERED_CALL, 1);
                told = EndTold::NotRead;
            }
        }
        told
    }

    fn not_understood(&mut self, what: &NotUnderstood) -> EndTold {
        match what {
            NotUnderstood::Unreadable => self.now().format.unreadable_lines += 1,
            NotUnderstood::NewLine {
                kind,
                version,
                looks_like_a_turn,
            } => {
                self.turn_to(version.as_deref());
                let kinds = &mut self.now().format.new_kinds_of_line;
                *kinds.entry(kind.clone()).or_default() += 1;
                return self.maybe_a_turn(*looks_like_a_turn);
            }
            NotUnderstood::NewBlocks { version, kinds } => {
                self.turn_to(version.as_deref());
                let known = &mut self.now().format.new_kinds_of_block;
                for kind in kinds {
                    *known.entry(kind.clone()).or_default() += 1;
                }
            }
            NotUnderstood::WithoutAField(line) => return self.without_a_field(line),
        }
        EndTold::AsFarAsRead
    }

    fn maybe_a_turn(&mut self, looks_like_a_turn: bool) -> EndTold {
        let now = self.now();
        now.a_turn_not_read |= looks_like_a_turn;
        if looks_like_a_turn && now.assistant_lines == 0 {
            EndTold::NotRead
        } else {
            EndTold::AsFarAsRead
        }
    }

    fn without_a_field(&mut self, line: &WithoutAField) -> EndTold {
        self.turn_to(line.version.as_deref());
        let now = self.now();
        for field in &line.lacks {
            now.lacks(&format!("{}.{field}", line.kind), 1);
        }
        if line.by_subagent {
            return EndTold::AsFarAsRead;
        }
        let is_a_turn = line.kind == "assistant";
        let is_told = line.kind == "user";
        now.assistant_lines_not_read |= is_a_turn;
        now.results_not_read |= is_told;
        now.times_not_read |= (is_a_turn || is_told) && line.at.is_none();
        if is_a_turn || is_told {
            return EndTold::NotRead;
        }
        self.maybe_a_turn(line.has_no_kind_but_looks_like_a_turn)
    }

    pub(crate) fn end_is_read(&mut self) {
        self.end_not_read_in = None;
    }

    pub(crate) fn end_is_not_read(&mut self) {
        self.end_not_read_in = Some(self.now);
    }

    pub(crate) fn judged(mut self) -> Vec<Format> {
        for without in &self.without_a_command {
            let tally = &mut self.tallies[without.tally];
            tally.commands_not_read = true;
            tally.lacks(COMMAND, 1);
        }
        let end_not_read_in = self.end_not_read_in;
        self.tallies
            .into_iter()
            .enumerate()
            .map(|(at, tally)| tally.judged(end_not_read_in != Some(at)))
            .collect()
    }
}
