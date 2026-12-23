#[derive(Debug, Clone, PartialEq)]
pub enum Exchanged {
    Text(String),
    Whole(String),
    Real(f64),
    Truth(bool),
    Nothing,
}

impl Exchanged {
    pub fn read(written: &str) -> Option<Exchanged> {
        let (kind, rest) = written.split_once(' ').unwrap_or((written, ""));
        match kind {
            "text" => unescaped(rest.strip_prefix('"')?.strip_suffix('"')?).map(Exchanged::Text),
            "whole" if is_whole(rest) => Some(Exchanged::Whole(String::from(rest))),
            "real" => rest.parse().ok().map(Exchanged::Real),
            "truth" => rest.parse().ok().map(Exchanged::Truth),
            "nothing" if rest.is_empty() => Some(Exchanged::Nothing),
            _ => None,
        }
    }

    pub fn written(&self) -> String {
        match self {
            Exchanged::Text(text) => format!("text \"{}\"", escaped(text)),
            Exchanged::Whole(digits) => format!("whole {digits}"),
            Exchanged::Real(real) => format!("real {real:?}"),
            Exchanged::Truth(truth) => format!("truth {truth}"),
            Exchanged::Nothing => String::from("nothing"),
        }
    }
}

pub fn read_input(line: &str) -> Option<Vec<Exchanged>> {
    line.split('\t').map(Exchanged::read).collect()
}

pub fn written_input(input: &[Exchanged]) -> String {
    let written: Vec<String> = input.iter().map(Exchanged::written).collect();
    written.join("\t")
}

pub fn escaped(text: &str) -> String {
    text.chars()
        .map(|letter| match letter {
            ' '..='~' if letter != '\\' => String::from(letter),
            _ => format!("\\u{{{:x}}}", u32::from(letter)),
        })
        .collect()
}

fn unescaped(written: &str) -> Option<String> {
    let mut parts = written.split('\\');
    let mut text = String::from(parts.next()?);
    for part in parts {
        let (code, after) = part.strip_prefix("u{")?.split_once('}')?;
        text.push(char::from_u32(u32::from_str_radix(code, 16).ok()?)?);
        text.push_str(after);
    }
    Some(text)
}

fn is_whole(written: &str) -> bool {
    let digits = written.strip_prefix('-').unwrap_or(written);
    written == "0"
        || (!digits.is_empty()
            && !digits.starts_with('0')
            && digits.bytes().all(|byte| byte.is_ascii_digit()))
}
