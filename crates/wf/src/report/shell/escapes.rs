use std::iter::Peekable;
use std::slice::Iter;

const HEX: u32 = 16;
const OCTAL: u32 = 8;
const KEPT_OF_A_CONTROL_CHARACTER: u32 = 0x1f;

pub fn with_escapes_undone(text: &str) -> String {
    let letters: Vec<char> = text.chars().collect();
    decoded(&letters, false)
}

pub(super) fn decoded(quoted: &[char], ends_at_nul: bool) -> String {
    let mut bytes = Vec::new();
    let mut rest = quoted.iter().peekable();
    while let Some(c) = rest.next() {
        let given = if *c == '\\' {
            escaped(&mut rest)
        } else {
            Given::Letter(*c)
        };
        match given {
            Given::Byte(0) | Given::Letter('\0') if ends_at_nul => break,
            Given::Byte(byte) => bytes.push(byte),
            Given::Letter(letter) => push(&mut bytes, letter),
            Given::AsWritten(letter) => {
                bytes.push(b'\\');
                bytes.extend(letter.map(String::from).unwrap_or_default().bytes());
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

enum Given {
    Byte(u8),
    Letter(char),
    AsWritten(Option<char>),
}

fn push(bytes: &mut Vec<u8>, letter: char) {
    bytes.extend_from_slice(letter.encode_utf8(&mut [0; 4]).as_bytes());
}

fn escaped(rest: &mut Peekable<Iter<'_, char>>) -> Given {
    let Some(kind) = rest.next().copied() else {
        return Given::AsWritten(None);
    };
    let numbered = match kind {
        '0'..='7' => {
            let first = kind.to_digit(OCTAL).unwrap_or_default();
            return byte(number(rest, OCTAL, 2, Some(first)), kind);
        }
        'x' => return byte(number(rest, HEX, 2, None), kind),
        'u' => number(rest, HEX, 4, None),
        'U' => number(rest, HEX, 8, None),
        'c' => rest
            .next()
            .map(|control| u32::from(*control) & KEPT_OF_A_CONTROL_CHARACTER),
        _ => {
            return match kind {
                'a' => Given::Letter('\x07'),
                'b' => Given::Letter('\x08'),
                'e' | 'E' => Given::Letter('\x1b'),
                'f' => Given::Letter('\x0c'),
                'n' => Given::Letter('\n'),
                'r' => Given::Letter('\r'),
                't' => Given::Letter('\t'),
                'v' => Given::Letter('\x0b'),
                '\\' | '\'' | '"' | '?' => Given::Letter(kind),
                _ => Given::AsWritten(Some(kind)),
            };
        }
    };
    match numbered {
        Some(number) => {
            Given::Letter(char::from_u32(number).unwrap_or(char::REPLACEMENT_CHARACTER))
        }
        None => Given::AsWritten(Some(kind)),
    }
}

fn byte(number: Option<u32>, kind: char) -> Given {
    match number {
        Some(number) => Given::Byte(number.to_le_bytes()[0]),
        None => Given::AsWritten(Some(kind)),
    }
}

fn number(
    rest: &mut Peekable<Iter<'_, char>>,
    radix: u32,
    most_digits: usize,
    first: Option<u32>,
) -> Option<u32> {
    let mut number = first;
    for _ in 0..most_digits {
        let Some(digit) = rest.peek().and_then(|c| c.to_digit(radix)) else {
            break;
        };
        rest.next();
        number = Some(number.unwrap_or_default() * radix + digit);
    }
    number
}

#[cfg(test)]
mod tests {
    use super::{decoded, with_escapes_undone};

    #[test]
    fn an_escape_in_dollar_quotes_is_what_bash_makes_of_it() {
        for (quoted, wanted) in [
            (r"a\nb\tc", "a\nb\tc"),
            (r#"\\ \' \" \?"#, r#"\ ' " ?"#),
            (r"\x6d\155\u006d\U0000006d", "mmmm"),
            (r"\xc3\xa9\u00e9", "éé"),
            (r"\1012", "A2"),
            (r"\cJa", "\na"),
            (r"\q\xz\", r"\q\xz\"),
            (r"kept\0dropped", "kept"),
        ] {
            let quoted: Vec<char> = quoted.chars().collect();
            assert_eq!(decoded(&quoted, true), wanted, "{quoted:?}");
        }
    }

    #[test]
    fn a_printed_nul_is_written_and_only_ends_a_dollar_quoted_word() {
        for text in [r"a\0\tb", r"a\x00\tb", r"a\u0000\tb"] {
            assert_eq!(with_escapes_undone(text), "a\0\tb", "{text}");
            assert_eq!(
                decoded(&text.chars().collect::<Vec<_>>(), true),
                "a",
                "{text}"
            );
        }
    }
}
