use std::io::{self, Read, Seek, SeekFrom};

const READ_FROM_THE_END_BYTES: u64 = 1024 * 1024;

pub(crate) fn shown_at_the_end(
    output: &mut (impl Read + Seek),
    length: u64,
    most: u64,
) -> io::Result<String> {
    let begins = length.saturating_sub(READ_FROM_THE_END_BYTES);
    output.seek(SeekFrom::Start(begins))?;
    let mut read = Vec::new();
    output
        .take(READ_FROM_THE_END_BYTES)
        .read_to_end(&mut read)?;
    let most = usize::try_from(most).unwrap_or(usize::MAX);
    if begins == 0 {
        return Ok(end_as_shown(&read, most));
    }
    let shown = as_shown(after_a_code_cut_in_half(&read, most), Begins::Later);
    Ok(last_of(&shown, most))
}

pub(crate) fn end_as_shown(whole: &[u8], most: usize) -> String {
    last_of(&as_shown(whole, Begins::AtTheStart), most)
}

fn last_of(shown: &[u8], most: usize) -> String {
    let last = &shown[shown.len().saturating_sub(most)..];
    String::from_utf8_lossy(last).into_owned()
}

fn after_a_code_cut_in_half(read: &[u8], most: usize) -> &[u8] {
    let near_the_cut = &read[..read.len().min(most.saturating_mul(2))];
    near_the_cut
        .iter()
        .enumerate()
        .find_map(|(at, byte)| match byte {
            b'\n' | b'\r' | 0x07 => Some(&read[at + 1..]),
            0x1b => Some(&read[at..]),
            _ => None,
        })
        .unwrap_or(read)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Begins {
    AtTheStart,
    Later,
}

struct Run {
    line: Vec<u8>,
    times: usize,
    ends: bool,
    may_have_begun_earlier: bool,
}

impl Run {
    fn write_to(&self, shown: &mut Vec<u8>) {
        let at_least = match self.may_have_begun_earlier {
            true => "at least ",
            false => "",
        };
        let count = format!(" (this line {at_least}{} times in a row)", self.times);
        let is_longer_than_its_count =
            (self.times - 1).saturating_mul(self.line.len() + 1) > count.len();
        if is_longer_than_its_count {
            shown.extend_from_slice(&self.line);
            shown.extend_from_slice(count.as_bytes());
        } else {
            shown.extend(vec![self.line.as_slice(); self.times].join(&b'\n'));
        }
        if self.ends {
            shown.push(b'\n');
        }
    }
}

fn as_shown(output: &[u8], begins: Begins) -> Vec<u8> {
    let mut shown = Vec::with_capacity(output.len());
    let mut run: Option<Run> = None;
    for raw in output.split_inclusive(|byte| *byte == b'\n') {
        let (raw, ends) = match raw.strip_suffix(b"\n") {
            Some(raw) => (raw, true),
            None => (raw, false),
        };
        let line = last_state_of(raw);
        match &mut run {
            Some(run) if run.line == line => {
                run.times += 1;
                run.ends = ends;
            }
            _ => {
                let next = Run {
                    line,
                    times: 1,
                    ends,
                    may_have_begun_earlier: run.is_none() && begins == Begins::Later,
                };
                if let Some(before) = run.replace(next) {
                    before.write_to(&mut shown);
                }
            }
        }
    }
    if let Some(last) = run {
        last.write_to(&mut shown);
    }
    shown
}

fn last_state_of(raw: &[u8]) -> Vec<u8> {
    let line = failures::without_escapes(raw);
    let states = || line.split(|byte| *byte == b'\r');
    states()
        .rfind(|state| !state.trim_ascii().is_empty())
        .or_else(|| states().next())
        .unwrap_or_default()
        .to_vec()
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::io::{self, Cursor, Read, Seek, SeekFrom};

    use super::{READ_FROM_THE_END_BYTES, shown_at_the_end};

    const MOST: u64 = 4000;

    fn shown(output: impl AsRef<[u8]>) -> String {
        let output = output.as_ref();
        let length = u64::try_from(output.len()).unwrap();
        shown_at_the_end(&mut Cursor::new(output), length, MOST).unwrap()
    }

    fn longer_than_is_read(start: &str, then: &str, end: &str) -> String {
        let window = usize::try_from(READ_FROM_THE_END_BYTES).unwrap();
        let times = (window - end.len()) / then.len() + 1;
        format!("{start}{}{end}", then.repeat(times))
    }

    #[test]
    fn an_error_before_a_line_redrawn_a_thousand_times_is_shown_with_its_last_state() {
        for (before, after) in [("\r", ""), ("", "\r"), ("\x1b[2K\x1b[1G", "")] {
            let mut output = String::from("\x1b[1;31merror\x1b[0m: no such crate\n");
            for percent in 1..=1000 {
                write!(
                    output,
                    "{before}\x1b[32mloading\x1b[0m {percent}/1000{after}"
                )
                .unwrap();
            }
            assert_eq!(shown(&output), "error: no such crate\nloading 1000/1000");
            assert_eq!(
                shown(output + "\ndone\n"),
                "error: no such crate\nloading 1000/1000\ndone\n"
            );
        }
    }

    #[test]
    fn a_carriage_return_before_a_line_feed_loses_no_line() {
        assert_eq!(
            shown("one\r\n\r\ntwo\r\r\nthree\r\n"),
            "one\n\ntwo\nthree\n"
        );
    }

    #[test]
    fn a_run_of_the_same_line_is_said_once_with_its_count_where_that_is_shorter() {
        let waits = "waiting for the lock\n";
        assert_eq!(
            shown(format!("a\n{}b\n", waits.repeat(300))),
            "a\nwaiting for the lock (this line 300 times in a row)\nb\n"
        );
        assert_eq!(
            shown("\x1b[1mwaiting for the lock\x1b[0m\n".repeat(3).trim_end()),
            "waiting for the lock (this line 3 times in a row)"
        );
        for short in ["}\n}\n\n\n", "}\n}", "ok\nok\nok\n"] {
            assert_eq!(shown(short), short);
        }
    }

    #[test]
    fn a_run_that_may_have_begun_before_what_was_read_says_so() {
        let said = shown(longer_than_is_read("", "waiting for the lock\n", "end\n"));
        assert!(
            said.starts_with("waiting for the lock (this line at least "),
            "{said}"
        );
        assert!(said.ends_with(" times in a row)\nend\n"), "{said}");
    }

    #[test]
    fn a_code_cut_in_half_where_reading_begins_leaves_nothing_of_itself() {
        let window = usize::try_from(READ_FROM_THE_END_BYTES).unwrap();
        for code in [
            "\x1b[38;5;196m",
            "\x1b]8;;https://a.test\x07",
            "\x1b]8;;https://a.test\x1b\\",
        ] {
            for cut in 1..code.len() {
                let end = "\x1b[0m".repeat((window - code.len()) / 4 - 4) + "error: no\n";
                let read = code.len() - cut + end.len();
                let filler = "\x1b".repeat(window - read);
                let output = format!("before\n{code}{filler}{end}");
                assert_eq!(output.len() - window, "before\n".len() + cut);
                assert_eq!(shown(output), "error: no\n", "{code:?} cut at {cut}");
            }
        }
    }

    #[test]
    fn plain_output_is_answered_with_its_last_bytes_as_they_are() {
        let mut long = String::new();
        for line in 0..100_000 {
            writeln!(long, "\tline {line} of a caf\u{e9}  ").unwrap();
        }
        let one_line = "\u{20ac}".repeat(500_000);
        for plain in ["", "\n", "no line feed", "a\n\n  b\t\n", &long, &one_line] {
            let bytes = plain.as_bytes();
            let last = &bytes[bytes.len().saturating_sub(4000)..];
            assert_eq!(shown(plain), String::from_utf8_lossy(last));
        }
    }

    #[test]
    fn invalid_utf_8_is_still_shown() {
        assert_eq!(shown(b"a \xff\x1b[0m b\n"), "a \u{fffd} b\n");
    }

    struct Counted {
        length: u64,
        at: u64,
        read: u64,
    }

    impl Read for Counted {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            let left = usize::try_from(self.length - self.at).unwrap();
            let many = into.len().min(left);
            into[..many].fill(b'x');
            let bytes = u64::try_from(many).unwrap();
            self.at += bytes;
            self.read += bytes;
            Ok(many)
        }
    }

    impl Seek for Counted {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            let SeekFrom::Start(at) = to else {
                return Err(io::ErrorKind::Unsupported.into());
            };
            self.at = at;
            Ok(at)
        }
    }

    #[test]
    fn of_a_gigabyte_with_no_line_feed_only_a_fixed_number_of_bytes_is_read() {
        let mut output = Counted {
            length: 1 << 30,
            at: 0,
            read: 0,
        };
        let said = shown_at_the_end(&mut output, 1 << 30, MOST).unwrap();
        assert_eq!(said, "x".repeat(4000));
        assert_eq!(output.read, READ_FROM_THE_END_BYTES);
    }
}
