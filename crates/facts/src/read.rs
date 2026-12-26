use std::io::BufRead;

use crate::event::{Event, events_of};
use crate::line::{Line, Usage};

pub const LINE_LIMIT_BYTES: usize = 64 << 20;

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

pub fn read(lines: impl BufRead, mut take: impl FnMut(Event)) -> std::io::Result<u64> {
    read_lines(lines, |line| {
        events_of(line).into_iter().for_each(&mut take)
    })
}

pub fn read_with_the_apps_totals(
    lines: impl BufRead,
    mut take: impl FnMut(Told),
) -> std::io::Result<u64> {
    read_lines(lines, |line| match line {
        Line::CostState(state) => state
            .total()
            .into_iter()
            .for_each(|total| take(Told::AppsOwnTotal(total))),
        line => events_of(line)
            .into_iter()
            .for_each(|event| take(Told::Event(Box::new(event)))),
    })
}

fn read_lines(mut lines: impl BufRead, mut take: impl FnMut(Line)) -> std::io::Result<u64> {
    let mut broken_lines = 0;
    let mut line = Vec::new();
    loop {
        match next_line(&mut lines, &mut line, LINE_LIMIT_BYTES)? {
            Read::End => return Ok(broken_lines),
            Read::TooLong => broken_lines += 1,
            Read::Line if line.trim_ascii().is_empty() => {}
            Read::Line => match serde_json::from_slice(&line) {
                Ok(line) => take(line),
                Err(_) => broken_lines += 1,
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
