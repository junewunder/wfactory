use std::collections::{BTreeMap, BTreeSet, HashSet};

use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;

use crate::line::{Assistant, Line, User, is_a_kind_of_block_read_here};
use crate::read::Seen;
use crate::reading::CLAUDE_CODE;

pub const NAME_LIMIT_CHARS: usize = 40;
const NO_KIND: &str = "type";
const ANOTHER_SHAPE: &str = "known-shape";
const ALL_FROM_CALLS: [Fact; 4] = [Fact::Calls, Fact::FailedCalls, Fact::Edits, Fact::Checks];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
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
    },
    NewBlocks {
        version: Option<String>,
        kinds: Vec<String>,
    },
    WithoutAField(WithoutAField),
}

pub(crate) struct WithoutAField {
    kind: String,
    lacks: BTreeSet<&'static str>,
    version: Option<String>,
    by_subagent: bool,
    at: Option<Timestamp>,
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
                at: time_of(&line),
            })
        };
        match line["type"].as_str() {
            None => without("line", BTreeSet::from([NO_KIND])),
            Some(kind @ ("user" | "assistant" | "attachment" | "system")) => {
                without(kind, lacked_by(kind, &line))
            }
            Some(kind) => NotUnderstood::NewLine { kind: shown(kind) },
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

#[derive(Default)]
struct Tally {
    format: Format,
    reply: Option<String>,
    assistant_lines: u64,
    turns: u64,
    turns_with_a_model: u64,
    turns_with_tokens: u64,
    calls: u64,
    results: u64,
    calls_not_read: bool,
    calls_missing: bool,
    went_on_after_a_call: bool,
    results_not_read: bool,
    assistant_lines_not_read: bool,
    times_not_read: bool,
}

impl Tally {
    fn assistant(&mut self, line: &Assistant) {
        self.assistant_lines += 1;
        if line.is_a_provider_error() || !line.is_a_turn() {
            return;
        }
        self.turns += 1;
        let reply = line.reply().map(str::to_owned);
        self.went_on_after_a_call |= self.calls > 0 && self.reply != reply;
        self.reply = reply;
        self.turns_with_a_model += u64::from(line.model().is_some());
        self.turns_with_tokens += u64::from(
            line.usage()
                .is_some_and(|used| used.input_tokens.is_some() && used.output_tokens.is_some()),
        );
        self.calls_missing |=
            line.stopped_for_a_call() || line.says_nothing() || line.has_a_new_kind_of_block();
    }

    fn judged(self, end_is_read: bool) -> Format {
        let mut format = self.format;
        let is_unfamiliar = !format.new_kinds_of_line.is_empty()
            || !format.lines_without_a_field.is_empty()
            || format.unreadable_lines > 0;
        let no_turn_is_read =
            self.assistant_lines == 0 && (is_unfamiliar || self.assistant_lines_not_read);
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
        distrust(
            &[Fact::FailedCalls],
            self.results == 0 && self.went_on_after_a_call,
        );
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
        distrust(&[Fact::Ended], no_turn_is_read || !end_is_read);
        format
    }
}

#[derive(Default)]
pub(crate) struct Formats {
    tallies: Vec<Tally>,
    now: usize,
    calls: HashSet<String>,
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

    pub(crate) fn see(&mut self, seen: &Seen) {
        match seen {
            Seen::Line(line) => self.line(line),
            Seen::NotUnderstood(what) => self.not_understood(what),
        }
    }

    fn line(&mut self, line: &Line) {
        let Some(head) = line.head() else {
            return;
        };
        self.turn_to(head.version.as_deref());
        if head.is_sidechain {
            return;
        }
        match line {
            Line::Assistant(assistant) => {
                self.now().assistant(assistant);
                for call in assistant.calls_made() {
                    self.now().calls += 1;
                    self.calls.extend(call.map(str::to_owned));
                }
            }
            Line::User(user) => self.results_of(user),
            _ => {}
        }
    }

    fn results_of(&mut self, user: &User) {
        for call in user.calls_answered() {
            let call_was_read = call.is_none_or(|call| self.calls.contains(call));
            let now = self.now();
            now.results += 1;
            now.calls_not_read |= !call_was_read;
        }
    }

    fn not_understood(&mut self, what: &NotUnderstood) {
        match what {
            NotUnderstood::Unreadable => self.now().format.unreadable_lines += 1,
            NotUnderstood::NewLine { kind } => {
                let kinds = &mut self.now().format.new_kinds_of_line;
                *kinds.entry(kind.clone()).or_default() += 1;
            }
            NotUnderstood::NewBlocks { version, kinds } => {
                self.turn_to(version.as_deref());
                let known = &mut self.now().format.new_kinds_of_block;
                for kind in kinds {
                    *known.entry(kind.clone()).or_default() += 1;
                }
            }
            NotUnderstood::WithoutAField(line) => self.without_a_field(line),
        }
    }

    fn without_a_field(&mut self, line: &WithoutAField) {
        self.turn_to(line.version.as_deref());
        let now = self.now();
        for field in &line.lacks {
            let name = format!("{}.{field}", line.kind);
            *now.format.lines_without_a_field.entry(name).or_default() += 1;
        }
        if line.by_subagent {
            return;
        }
        let is_a_turn = line.kind == "assistant";
        let is_told = line.kind == "user";
        now.assistant_lines_not_read |= is_a_turn;
        now.results_not_read |= is_told;
        now.times_not_read |= (is_a_turn || is_told) && line.at.is_none();
        if is_a_turn || is_told {
            self.end_not_read_in = Some(self.now);
        }
    }

    pub(crate) fn end_is_read(&mut self) {
        self.end_not_read_in = None;
    }

    pub(crate) fn judged(self) -> Vec<Format> {
        let end_not_read_in = self.end_not_read_in;
        self.tallies
            .into_iter()
            .enumerate()
            .map(|(at, tally)| tally.judged(end_not_read_in != Some(at)))
            .collect()
    }
}
