use std::fs::File;
use std::io::{BufRead, Read as _, Seek, SeekFrom};

use crate::event::{Event, events_of};
use crate::formats::NotUnderstood;
use crate::line::{Line, ToldOf};

pub const LINE_LIMIT_BYTES: usize = 64 << 20;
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

pub fn read(lines: impl BufRead, take: impl FnMut(Event)) -> std::io::Result<u64> {
    read_with_what_it_was_told_of(lines, take, |_| {})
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

pub(crate) fn read_lines(
    mut lines: impl BufRead,
    mut see: impl FnMut(Seen),
) -> std::io::Result<u64> {
    let mut broken_lines = 0;
    let mut line = Vec::new();
    loop {
        match next_line(&mut lines, &mut line, LINE_LIMIT_BYTES)? {
            Read::End => return Ok(broken_lines),
            Read::TooLong => {
                broken_lines += 1;
                see(Seen::NotUnderstood(NotUnderstood::Unreadable));
            }
            Read::Line if line.trim_ascii().is_empty() => {}
            Read::Line => match serde_json::from_slice(&line) {
                Ok(Line::Other) => see(Seen::NotUnderstood(NotUnderstood::in_line(&line))),
                Ok(known) => {
                    if known.has_a_new_kind_of_block() {
                        see(Seen::NotUnderstood(NotUnderstood::in_blocks_of(&line)));
                    }
                    see(Seen::Line(Box::new(known)));
                }
                Err(_) => {
                    broken_lines += 1;
                    see(Seen::NotUnderstood(NotUnderstood::in_line(&line)));
                }
            },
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
