const ESCAPE: char = '\u{1b}';
const BELL: char = '\u{7}';

pub fn lines_in(raw: &[u8]) -> Vec<String> {
    let text = without_escapes(&String::from_utf8_lossy(raw));
    let lines: Vec<String> = text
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

fn without_escapes(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(ESCAPE) {
        kept.push_str(before);
        rest = after_the_sequence(after);
    }
    kept.push_str(rest);
    kept
}

fn after_the_sequence(text: &str) -> &str {
    if let Some(control) = text.strip_prefix('[') {
        return control
            .split_once(|c| ('\u{40}'..='\u{7e}').contains(&c))
            .map_or("", |(_, after)| after);
    }
    if let Some(command) = text.strip_prefix(']') {
        let ends = [command.split_once(BELL), command.split_once("\u{1b}\\")];
        return ends
            .into_iter()
            .flatten()
            .map(|(_, after)| after)
            .max_by_key(|after| after.len())
            .unwrap_or(command);
    }
    let last = text.trim_start_matches(|c| ('\u{20}'..='\u{2f}').contains(&c));
    last.strip_prefix(|c| ('\u{30}'..='\u{7e}').contains(&c))
        .unwrap_or(last)
}

#[cfg(test)]
mod tests {
    use super::lines_in;

    #[test]
    fn a_line_loses_its_colours_links_and_carriage_returns_and_keeps_its_words() {
        let table: [(&[u8], &[&str]); 13] = [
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
            (b"a \xff b\x08", &["a \u{fffd} b"]),
        ];
        for (raw, lines) in table {
            assert_eq!(lines_in(raw), lines, "{raw:?}");
        }
    }
}
