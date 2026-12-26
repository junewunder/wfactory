mod history;
mod item;

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use jiff::Timestamp;
use wf::hook::App;

pub(crate) use self::history::Meta;
use self::history::{History, Line};
use crate::check::NamedChecks;
use crate::event::Event;
use crate::facts::Facts;
use crate::read::{
    LINE_LIMIT_BYTES, Lacks, Read, each_line, next_line, parsed_also_without_a_time, time_of,
};
use crate::reading::Reading;

const ADDED_BY_AN_EDITOR: &str = "# Context from my IDE setup:";
const REQUEST_BELOW_WHAT_AN_EDITOR_ADDED: &str = "## My request for Codex:";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotRead {
    pub broken_lines: u64,
    pub unknown_items: u64,
}

pub fn read(lines: impl BufRead, mut take: impl FnMut(Event)) -> std::io::Result<NotRead> {
    let mut history = History::default();
    let broken_lines = each_line(lines, |line| {
        serde_json::from_slice(line)
            .and_then(|line| history.take(line, &mut take))
            .is_ok()
    })?;
    let unknown_items = history.end(&mut take);
    Ok(NotRead {
        broken_lines,
        unknown_items,
    })
}

pub(crate) fn read_also_without_a_time(
    lines: impl BufRead,
    mut take: impl FnMut(Option<Timestamp>, Event),
) -> std::io::Result<Lacks> {
    let mut history = History::default();
    let mut take = |event: Event| take(time_of(&event), event);
    let mut events_without_a_time = 0;
    let broken_lines = each_line(lines, |line| {
        let Some((line, has_a_time)) = parsed_also_without_a_time::<Line>(line) else {
            return false;
        };
        events_without_a_time += u64::from(!has_a_time && line.is_an_event());
        history.take(line, &mut take).is_ok()
    })?;
    history.end(&mut take);
    Ok(Lacks {
        broken_lines,
        events_without_a_time,
    })
}

pub fn facts_of(
    session: &str,
    history: impl BufRead,
    named: &NamedChecks,
) -> std::io::Result<Facts> {
    let mut reading = Reading::new(named);
    let not_read = read(history, |event| reading.take(event))?;
    Ok(Facts {
        app: App::Codex.to_string(),
        unknown_items: Some(not_read.unknown_items),
        formats: None,
        ..reading.facts(session, not_read.broken_lines)
    })
}

pub fn without_what_an_editor_added(message: &str) -> Option<&str> {
    let typed = match message.trim_start().starts_with(ADDED_BY_AN_EDITOR) {
        true => message.split_once(REQUEST_BELOW_WHAT_AN_EDITOR_ADDED)?.1,
        false => message,
    };
    Some(typed.trim()).filter(|typed| !typed.is_empty())
}

pub(crate) fn meta_of(history: &Path) -> std::io::Result<Option<Meta>> {
    meta_in(File::open(history)?)
}

pub(crate) fn meta_in(history: impl std::io::Read) -> std::io::Result<Option<Meta>> {
    let mut first = Vec::new();
    let mut lines = BufReader::new(history);
    Ok(match next_line(&mut lines, &mut first, LINE_LIMIT_BYTES)? {
        Read::Line => Meta::in_the_line(&first),
        Read::TooLong | Read::End => None,
    })
}
