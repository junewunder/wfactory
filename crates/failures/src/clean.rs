use std::ops::RangeInclusive;

const ESCAPE: u8 = 0x1b;
const BELL: u8 = 0x07;

pub fn lines_in(raw: &[u8]) -> Vec<String> {
    let shown = without_escapes(raw);
    let lines: Vec<String> = String::from_utf8_lossy(&shown)
        .split('\r')
        .map(|line| {
            line.chars()
                .filter(|c| *c == '\t' || !c.is_control())
                .collect::<String>()
        })
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        vec![String::new()]
    } else {
        lines
    }
}

pub fn without_escapes(raw: &[u8]) -> Vec<u8> {
    let mut kept = Vec::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.iter().position(|byte| *byte == ESCAPE) {
        kept.extend_from_slice(&rest[..at]);
        let sequence = &rest[at + 1..];
        if goes_to_the_start_of_the_line(sequence) {
            kept.push(b'\r');
        }
        rest = after_the_sequence(sequence);
    }
    kept.extend_from_slice(rest);
    kept
}

fn goes_to_the_start_of_the_line(sequence: &[u8]) -> bool {
    [&b"[G"[..], b"[0G", b"[1G"]
        .iter()
        .any(|to_the_start| sequence.starts_with(to_the_start))
}

fn after_the_sequence(text: &[u8]) -> &[u8] {
    if let Some(control) = text.strip_prefix(b"[") {
        return after_the_last_byte(control, 0x20..=0x3f, 0x40..=0x7e);
    }
    if let Some(command) = text.strip_prefix(b"]") {
        let end = command
            .iter()
            .position(|byte| matches!(*byte, BELL | ESCAPE))
            .map(|at| &command[at..]);
        return match end {
            Some([BELL, after @ ..] | [ESCAPE, b'\\', after @ ..]) => after,
            _ => command,
        };
    }
    after_the_last_byte(text, 0x20..=0x2f, 0x30..=0x7e)
}

fn after_the_last_byte(
    text: &[u8],
    between: RangeInclusive<u8>,
    last: RangeInclusive<u8>,
) -> &[u8] {
    let many = text
        .iter()
        .take_while(|byte| between.contains(byte))
        .count();
    match &text[many..] {
        [byte, after @ ..] if last.contains(byte) => after,
        after => after,
    }
}

#[cfg(test)]
mod tests {
    use super::lines_in;

    #[test]
    fn a_line_loses_its_colours_links_and_carriage_returns_and_keeps_its_words() {
        let table: [(&[u8], &[&str]); 16] = [
            (b"plain\ttext", &["plain\ttext"]),
            (b"", &[""]),
            (b"\x1b[0m\r", &[""]),
            (b"\x1b[1;31merror\x1b[0m: no\r", &["error: no"]),
            (b"\x1b[31mFAILED\x1b(B\x1b[m", &["FAILED"]),
            (b"\x1b7one\x1b8 \x1b$(Btwo", &["one two"]),
            (b"a\x1b\x1b[31mb", &["ab"]),
            (b"cut off\x1b(", &["cut off"]),
            (b"Building 3/4\rerror: no", &["Building 3/4", "error: no"]),
            (b"\r\x1b[Kerror: no\r\r", &["error: no"]),
            (
                b"\x1b]8;;https://a.test\x1b\\link\x1b]8;;\x07 text",
                &["link text"],
            ),
            (b"\x1b]never ended", &["never ended"]),
            (b"\x1b]never ended \x1b[1mbold", &["never ended bold"]),
            (b"cut off\x1b[1;3", &["cut off"]),
            (
                b"3/4\x1b[2K\x1b[1G4/4\x1b[0Gdone\x1b[G",
                &["3/4", "4/4", "done"],
            ),
            (b"a \xff b\x08", &["a \u{fffd} b"]),
        ];
        for (raw, lines) in table {
            assert_eq!(lines_in(raw), lines, "{raw:?}");
        }
    }
}
