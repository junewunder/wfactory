use std::fs::File;
use std::io::{BufRead, Read as _, Seek, SeekFrom};
use std::sync::atomic::{AtomicUsize, Ordering};

use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::event::{Event, events_of};
use crate::formats::NotUnderstood;
use crate::line::{Line, ToldOf, Usage};

const MOST_READERS: usize = 4;
pub const LINE_LIMIT_BYTES: usize = 64 << 20;
const TIMESTAMP: &str = "timestamp";
const NO_TIME: Timestamp = Timestamp::MIN;
const LOOKED_AT_ONCE_BYTES: u64 = 64 << 10;

pub(crate) enum Seen {
    Line(Box<Line>),
    NotUnderstood(NotUnderstood),
}

pub(crate) enum Read {
    Line,
    TooLong,
    End,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Told {
    Event(Box<Event>),
    AppsOwnTotal(Usage),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Lacks {
    pub(crate) broken_lines: u64,
    pub(crate) events_without_a_time: u64,
}

pub fn read(lines: impl BufRead, take: impl FnMut(Event)) -> std::io::Result<u64> {
    read_with_what_it_was_told_of(lines, take, |_| {})
}

pub(crate) fn read_seeing_each_line(
    lines: impl BufRead,
    mut see: impl FnMut(&[u8]),
    mut take: impl FnMut(Event),
) -> std::io::Result<u64> {
    each_line(lines, |line| {
        see(line);
        let Ok(line) = serde_json::from_slice::<Line>(line) else {
            return false;
        };
        events_of(line).into_iter().for_each(&mut take);
        true
    })
}

pub fn read_with_the_apps_totals(
    lines: impl BufRead,
    mut take: impl FnMut(Told),
) -> std::io::Result<u64> {
    read_lines(lines, |seen| {
        let Seen::Line(line) = seen else {
            return;
        };
        match *line {
            Line::CostState(state) => state
                .total()
                .into_iter()
                .for_each(|total| take(Told::AppsOwnTotal(total))),
            line => events_of(line)
                .into_iter()
                .for_each(|event| take(Told::Event(Box::new(event)))),
        }
    })
}

pub fn read_with_what_it_was_told_of(
    lines: impl BufRead,
    mut take: impl FnMut(Event),
    mut hear: impl FnMut(ToldOf),
) -> std::io::Result<u64> {
    read_lines(lines, |seen| {
        if let Seen::Line(line) = seen {
            if let Line::Attachment(attached) = &*line {
                attached.told_of().into_iter().for_each(&mut hear);
            }
            events_of(*line).into_iter().for_each(&mut take);
        }
    })
}

pub(crate) fn end_of_the_last_line(file: &mut File, from: u64, to: u64) -> std::io::Result<u64> {
    let mut end = to;
    while end > from {
        let start = end.saturating_sub(LOOKED_AT_ONCE_BYTES).max(from);
        file.seek(SeekFrom::Start(start))?;
        let mut looked_at = Vec::new();
        file.by_ref()
            .take(end - start)
            .read_to_end(&mut looked_at)?;
        if let Some(newline) = looked_at.iter().rposition(|byte| *byte == b'\n') {
            return Ok(start + newline as u64 + 1);
        }
        end = start;
    }
    Ok(from)
}

pub(crate) fn read_also_without_a_time(
    lines: impl BufRead,
    mut take: impl FnMut(Option<Timestamp>, Event),
) -> std::io::Result<Lacks> {
    let mut events_without_a_time = 0;
    let broken_lines = each_line(lines, |line| {
        let Some((line, has_a_time)) = parsed_also_without_a_time(line) else {
            return false;
        };
        let events = events_of(line);
        events_without_a_time += u64::from(!has_a_time && !events.is_empty());
        for event in events {
            take(time_of(&event), event);
        }
        true
    })?;
    Ok(Lacks {
        broken_lines,
        events_without_a_time,
    })
}

pub(crate) fn time_of(event: &Event) -> Option<Timestamp> {
    Some(event.at).filter(|at| *at != NO_TIME)
}

pub(crate) fn parsed_also_without_a_time<T: DeserializeOwned>(line: &[u8]) -> Option<(T, bool)> {
    if let Ok(line) = serde_json::from_slice(line) {
        return Some((line, true));
    }
    let mut line: Value = serde_json::from_slice(line).ok()?;
    let has_a_time = line[TIMESTAMP]
        .as_str()
        .is_some_and(|at| at.parse::<Timestamp>().is_ok());
    if has_a_time {
        return None;
    }
    line.as_object_mut()?
        .insert(TIMESTAMP.to_owned(), json!(NO_TIME));
    Some((serde_json::from_value(line).ok()?, false))
}

pub(crate) fn read_lines(lines: impl BufRead, mut see: impl FnMut(Seen)) -> std::io::Result<u64> {
    each_line_or_too_long(lines, |line| {
        let Some(line) = line else {
            see(Seen::NotUnderstood(NotUnderstood::Unreadable));
            return false;
        };
        match serde_json::from_slice(line) {
            Ok(Line::Other) => see(Seen::NotUnderstood(NotUnderstood::in_line(line))),
            Ok(known) => {
                if known.has_a_new_kind_of_block() {
                    see(Seen::NotUnderstood(NotUnderstood::in_blocks_of(line)));
                }
                see(Seen::Line(Box::new(known)));
            }
            Err(_) => {
                see(Seen::NotUnderstood(NotUnderstood::in_line(line)));
                return false;
            }
        }
        true
    })
}

pub(crate) fn each_line(
    lines: impl BufRead,
    mut take: impl FnMut(&[u8]) -> bool,
) -> std::io::Result<u64> {
    each_line_or_too_long(lines, |line| line.is_some_and(&mut take))
}

fn each_line_or_too_long(
    mut lines: impl BufRead,
    mut take: impl FnMut(Option<&[u8]>) -> bool,
) -> std::io::Result<u64> {
    let mut broken_lines = 0;
    let mut line = Vec::new();
    loop {
        match next_line(&mut lines, &mut line, LINE_LIMIT_BYTES)? {
            Read::End => return Ok(broken_lines),
            Read::TooLong => broken_lines += u64::from(!take(None)),
            Read::Line if line.trim_ascii().is_empty() => {}
            Read::Line => broken_lines += u64::from(!take(Some(&line))),
        }
    }
}

pub(crate) fn next_line(
    lines: &mut impl BufRead,
    line: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<Read> {
    line.clear();
    let mut too_long = false;
    let mut began = false;
    loop {
        let buffered = match lines.fill_buf() {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            buffered => buffered?,
        };
        let newline = buffered.iter().position(|byte| *byte == b'\n');
        let taken = newline.map_or(buffered.len(), |at| at + 1);
        let at_the_end = taken == 0;
        began |= !at_the_end;
        too_long |= line.len() + taken > limit;
        if too_long {
            line.clear();
        } else {
            line.extend_from_slice(&buffered[..taken]);
        }
        lines.consume(taken);
        if newline.is_some() || at_the_end {
            return Ok(match (began, too_long) {
                (false, _) => Read::End,
                (true, true) => Read::TooLong,
                (true, false) => Read::Line,
            });
        }
    }
}

pub fn read_side_by_side<T: Sync, R: Send>(
    each: &[T],
    read: impl Fn(&T) -> anyhow::Result<R> + Sync,
) -> anyhow::Result<Vec<R>> {
    let readers = std::thread::available_parallelism().map_or(1, usize::from);
    let next = AtomicUsize::new(0);
    let read_some = || {
        let mut found = Vec::new();
        while let Some(one) = each.get(next.fetch_add(1, Ordering::Relaxed)) {
            found.push(read(one)?);
        }
        anyhow::Ok(found)
    };
    std::thread::scope(|scope| {
        let reading: Vec<_> = (0..readers.min(MOST_READERS))
            .map(|_| scope.spawn(read_some))
            .collect();
        let mut found = Vec::new();
        for read in reading {
            let read = read
                .join()
                .map_err(|_| anyhow::anyhow!("a reader of transcripts panicked"))?;
            found.extend(read?);
        }
        Ok(found)
    })
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;

    use super::{Read, next_line};

    #[test]
    fn a_line_over_the_limit_is_passed_over_and_the_next_one_is_read() {
        let text = b"short\nfar too long a line\nlast";
        let mut lines = BufReader::with_capacity(4, text.as_slice());
        let mut line = Vec::new();
        let mut read = Vec::new();
        loop {
            match next_line(&mut lines, &mut line, 8).unwrap() {
                Read::End => break,
                Read::TooLong => read.push(String::from("too long")),
                Read::Line => read.push(String::from_utf8(line.clone()).unwrap()),
            }
        }
        assert_eq!(read, ["short\n", "too long", "last"]);
    }
}
