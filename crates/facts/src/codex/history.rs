use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;
use wf::hook::sent_by_a_program;

use super::item::{Item, read_item};
use super::without_what_an_editor_added;
use crate::event::{Event, What};
use crate::line::{Sender, Usage};

const SESSION_META: &str = "session_meta";
const TURN_CONTEXT: &str = "turn_context";
const EVENT: &str = "event_msg";
const STARTED_BY_PROGRAMS: [&str; 2] = ["exec", "mcp"];
const FOR_AN_AGENT: &str = "subagent";

type Read<T> = serde_json::Result<T>;

#[derive(Deserialize)]
pub(super) struct Line {
    timestamp: Timestamp,
    ordinal: Option<u64>,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    payload: Value,
}

impl Line {
    pub(super) fn is_an_event(&self) -> bool {
        self.kind == EVENT
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Meta {
    pub(crate) id: String,
    session_id: Option<String>,
    parent_thread_id: Option<String>,
    pub(crate) cwd: PathBuf,
    #[serde(default)]
    source: Value,
    thread_source: Option<String>,
    subagent_history_start_ordinal: Option<u64>,
    git: Option<Git>,
}

#[derive(Debug, Clone, Deserialize)]
struct Git {
    branch: Option<String>,
}

impl Meta {
    pub(super) fn in_the_line(line: &[u8]) -> Option<Meta> {
        let line: Line = serde_json::from_slice(line).ok()?;
        (line.kind == SESSION_META)
            .then(|| serde_json::from_value(line.payload).ok())
            .flatten()
    }

    pub(crate) fn is_of_a_subagent(&self) -> bool {
        self.parent_thread_id.is_some()
            || self
                .session_id
                .as_ref()
                .is_some_and(|session| *session != self.id)
    }

    pub(crate) fn works_for(&self) -> Option<&str> {
        self.session_id
            .as_deref()
            .filter(|session| *session != self.id)
            .or(self.parent_thread_id.as_deref())
    }

    fn headless(&self) -> Option<bool> {
        let source = self.source.as_str()?;
        let for_an_agent = self.thread_source.as_deref() == Some(FOR_AN_AGENT);
        Some(for_an_agent || STARTED_BY_PROGRAMS.contains(&source))
    }
}

#[derive(Deserialize)]
struct TurnContext {
    cwd: Option<PathBuf>,
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Message {
    TaskStarted,
    TaskComplete {
        error: Option<Value>,
    },
    TurnAborted,
    TokenCount {
        info: Option<Counted>,
    },
    ItemCompleted {
        item: Value,
        started_at_ms: Option<i64>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Counted {
    total_token_usage: Total,
    last_token_usage: Option<Total>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Total {
    input_tokens: u64,
    cached_input_tokens: u64,
    cache_write_input_tokens: u64,
    output_tokens: u64,
}

impl Total {
    fn since(self, before: Total) -> Option<Total> {
        Some(Total {
            input_tokens: self.input_tokens.checked_sub(before.input_tokens)?,
            cached_input_tokens: self
                .cached_input_tokens
                .checked_sub(before.cached_input_tokens)?,
            cache_write_input_tokens: self
                .cache_write_input_tokens
                .checked_sub(before.cache_write_input_tokens)?,
            output_tokens: self.output_tokens.checked_sub(before.output_tokens)?,
        })
    }

    fn usage(self) -> Usage {
        let from_the_cache = self.cached_input_tokens + self.cache_write_input_tokens;
        Usage {
            input_tokens: Some(self.input_tokens.saturating_sub(from_the_cache)),
            cache_creation_input_tokens: Some(self.cache_write_input_tokens),
            cache_read_input_tokens: Some(self.cached_input_tokens),
            output_tokens: Some(self.output_tokens),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Part {
    #[default]
    Head,
    CopiedFromTheParent,
    Own,
}

#[derive(Default)]
pub(super) struct History {
    meta: Option<Meta>,
    part: Part,
    folder: Option<PathBuf>,
    model: Option<String>,
    counted: Total,
    has_counted: bool,
    ends_the_turn: Option<Event>,
    turn_is_over: bool,
    unknown_items: u64,
}

impl History {
    pub(super) fn take(&mut self, line: Line, take: &mut impl FnMut(Event)) -> Read<()> {
        if line.kind == SESSION_META {
            return self.met(line.payload);
        }
        let is_copied = self.is_copied(&line);
        match line.kind.as_str() {
            TURN_CONTEXT => {
                let context: TurnContext = serde_json::from_value(line.payload)?;
                self.folder = context.cwd.or(self.folder.take());
                self.model = context.model.or(self.model.take());
            }
            EVENT => {
                let message = serde_json::from_value(line.payload)?;
                if is_copied {
                    self.skip(&message);
                } else {
                    self.hear(message, line.timestamp, take)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn end(mut self, take: &mut impl FnMut(Event)) -> u64 {
        self.ends_the_turn.take().into_iter().for_each(take);
        self.unknown_items
    }

    fn met(&mut self, payload: Value) -> Read<()> {
        let met: Meta = serde_json::from_value(payload)?;
        match &self.meta {
            None => {
                self.folder = Some(met.cwd.clone());
                self.meta = Some(met);
            }
            Some(own) if own.id != met.id && self.part == Part::Head => {
                self.part = Part::CopiedFromTheParent;
            }
            Some(_) => {}
        }
        Ok(())
    }

    fn is_copied(&mut self, line: &Line) -> bool {
        let own_starts_at = self
            .meta
            .as_ref()
            .and_then(|meta| meta.subagent_history_start_ordinal)
            .zip(line.ordinal);
        let is_own = match (self.part, own_starts_at) {
            (Part::Own, _) => true,
            (_, Some((start, here))) => here >= start,
            (Part::Head, None) => true,
            (Part::CopiedFromTheParent, None) => self
                .meta
                .as_ref()
                .is_some_and(|own| line.payload["thread_id"] == own.id.as_str()),
        };
        self.part = match is_own {
            true => Part::Own,
            false => Part::CopiedFromTheParent,
        };
        !is_own
    }

    fn skip(&mut self, copied: &Message) {
        if let Message::TokenCount { info: Some(info) } = copied {
            self.counted = info.total_token_usage;
        }
    }

    fn event(&self, at: Timestamp, what: What) -> Event {
        let meta = self.meta.as_ref();
        let by_subagent = meta.is_some_and(Meta::is_of_a_subagent);
        Event {
            at,
            by_subagent,
            subagent: meta
                .filter(|_| by_subagent)
                .map(|subagent| subagent.id.clone()),
            headless: meta.and_then(Meta::headless),
            folder: self.folder.clone(),
            branch: meta
                .and_then(|meta| meta.git.as_ref())
                .and_then(|git| git.branch.clone()),
            is_copied_from_another_session: false,
            what,
        }
    }

    fn hear(&mut self, message: Message, at: Timestamp, take: &mut impl FnMut(Event)) -> Read<()> {
        match message {
            Message::TaskStarted => {
                self.ends_the_turn.take().into_iter().for_each(take);
                self.turn_is_over = false;
            }
            Message::TaskComplete { error } => {
                self.turn_is_over = true;
                if error.is_some() {
                    let ends_the_turn = true;
                    self.ends_with(at, What::ProviderError { ends_the_turn }, take);
                }
            }
            Message::TurnAborted => {
                self.turn_is_over = true;
                self.ends_with(at, What::Interruption, take);
            }
            Message::TokenCount { info } => {
                if let Some(used) = info.and_then(|info| self.used_since_the_last(&info)) {
                    let tokens = What::Tokens {
                        reply: None,
                        model: self.model.clone(),
                        used: Some(used.usage()),
                        is_its_last_count: true,
                    };
                    take(self.event(at, tokens));
                }
            }
            Message::ItemCompleted {
                item,
                started_at_ms,
            } => {
                let started = started_at_ms
                    .and_then(|started| Timestamp::from_millisecond(started).ok())
                    .unwrap_or(at);
                self.completed(read_item(item)?, started, at, take);
            }
            Message::Other => {}
        }
        Ok(())
    }

    fn ends_with(&mut self, at: Timestamp, what: What, take: &mut impl FnMut(Event)) {
        let end = self.event(at, what);
        self.ends_the_turn.replace(end).into_iter().for_each(take);
    }

    fn used_since_the_last(&mut self, info: &Counted) -> Option<Total> {
        let total = info.total_token_usage;
        let copied = std::mem::replace(&mut self.counted, total);
        if total == copied {
            return None;
        }
        let is_its_first = !std::mem::replace(&mut self.has_counted, true);
        if is_its_first && info.last_token_usage == Some(total) {
            return Some(total);
        }
        Some(total.since(copied).unwrap_or(total))
    }

    fn completed(
        &mut self,
        item: Item,
        started: Timestamp,
        at: Timestamp,
        take: &mut impl FnMut(Event),
    ) {
        let goes_on = matches!(item, Item::Asked(_)) || !self.turn_is_over;
        if goes_on && !matches!(item, Item::SaysNothing | Item::Unknown) {
            self.ends_the_turn.take().into_iter().for_each(&mut *take);
        }
        match item {
            Item::Asked(text) => {
                if let Some((from, text)) = self.sent(&text) {
                    take(self.event(at, What::Message { from, text }));
                }
            }
            Item::Answered {
                text,
                ends_the_turn: true,
            } => {
                let ends_the_turn = true;
                self.ends_with(
                    at,
                    What::Answer {
                        ends_the_turn,
                        text,
                    },
                    take,
                );
            }
            Item::Answered {
                text,
                ends_the_turn,
            } => take(self.event(
                at,
                What::Answer {
                    ends_the_turn,
                    text,
                },
            )),
            Item::Called(called) => {
                let (call, result) = called.in_two(self.folder.as_deref());
                take(self.event(started, call));
                take(self.event(at, result));
            }
            Item::Compacted => {
                let compaction = What::Compaction {
                    tokens_before: None,
                    tokens_after: None,
                };
                take(self.event(at, compaction));
            }
            Item::SaysNothing => {}
            Item::Unknown => self.unknown_items += 1,
        }
    }

    fn sent(&self, message: &str) -> Option<(Sender, String)> {
        let typed = without_what_an_editor_added(message)?;
        let is_headless = self.meta.as_ref().and_then(Meta::headless) != Some(false);
        let from = match is_headless || sent_by_a_program(typed) {
            true => Sender::Program,
            false => Sender::Person,
        };
        Some((from, typed.to_owned()))
    }
}

pub(super) fn folder_in(written: &str) -> Option<PathBuf> {
    let path = match written.strip_prefix("file://") {
        Some(url) => with_escapes_read(url)?,
        None => written.to_owned(),
    };
    Path::new(&path).is_absolute().then(|| PathBuf::from(path))
}

fn with_escapes_read(url: &str) -> Option<String> {
    let mut parts = url.split('%');
    let mut bytes = parts.next()?.as_bytes().to_vec();
    for part in parts {
        let (code, rest) = part.split_at_checked(2)?;
        bytes.push(u8::from_str_radix(code, 16).ok()?);
        bytes.extend_from_slice(rest.as_bytes());
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::folder_in;

    #[test]
    fn a_folder_is_read_from_a_path_and_from_a_file_address() {
        for (written, folder) in [
            ("/w/a b", Some("/w/a b")),
            ("file:///w/a%20b/%C3%A9", Some("/w/a b/é")),
            ("file:///w/50%", None),
            ("w", None),
        ] {
            assert_eq!(folder_in(written), folder.map(PathBuf::from), "{written}");
        }
    }
}
