mod history;
mod item;

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use wf::hook::App;

use self::history::History;
pub(crate) use self::history::Meta;
use crate::check::NamedChecks;
use crate::event::Event;
use crate::facts::Facts;
use crate::read::{LINE_LIMIT_BYTES, Read, next_line};
use crate::reading::Reading;

const ADDED_BY_AN_EDITOR: &str = "# Context from my IDE setup:";
const REQUEST_BELOW_WHAT_AN_EDITOR_ADDED: &str = "## My request for Codex:";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotRead {
    pub broken_lines: u64,
    pub unknown_items: u64,
}

pub fn read(mut lines: impl BufRead, mut take: impl FnMut(Event)) -> std::io::Result<NotRead> {
    let mut history = History::default();
    let mut broken_lines = 0;
    let mut line = Vec::new();
    loop {
        match next_line(&mut lines, &mut line, LINE_LIMIT_BYTES)? {
            Read::End => break,
            Read::TooLong => broken_lines += 1,
            Read::Line if line.trim_ascii().is_empty() => {}
            Read::Line => {
                let read = serde_json::from_slice(&line)
                    .and_then(|line| history.take(line, &mut take))
                    .is_ok();
                broken_lines += u64::from(!read);
            }
        }
    }
    let unknown_items = history.end(&mut take);
    Ok(NotRead {
        broken_lines,
        unknown_items,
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
