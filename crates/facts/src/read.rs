use std::io::BufRead;

use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::event::{Event, events_of};

pub const LINE_LIMIT_BYTES: usize = 64 << 20;
const TIMESTAMP: &str = "timestamp";
const NO_TIME: Timestamp = Timestamp::MIN;

pub(crate) enum Read {
    Line,
    TooLong,
    End,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Lacks {
    pub(crate) broken_lines: u64,
    pub(crate) events_without_a_time: u64,
}

pub fn read(lines: impl BufRead, mut take: impl FnMut(Event)) -> std::io::Result<u64> {
    each_line(lines, |line| {
        let read = serde_json::from_slice(line);
        read.map(|line| events_of(line).into_iter().for_each(&mut take))
            .is_ok()
    })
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

pub(crate) fn each_line(
    mut lines: impl BufRead,
    mut take: impl FnMut(&[u8]) -> bool,
) -> std::io::Result<u64> {
    let mut broken_lines = 0;
    let mut line = Vec::new();
    loop {
        match next_line(&mut lines, &mut line, LINE_LIMIT_BYTES)? {
            Read::End => return Ok(broken_lines),
            Read::TooLong => broken_lines += 1,
            Read::Line if line.trim_ascii().is_empty() => {}
            Read::Line => broken_lines += u64::from(!take(&line)),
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
