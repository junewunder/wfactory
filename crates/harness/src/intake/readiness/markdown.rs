mod passages;

use std::ops::Range;

pub use passages::{BlockQuotes, passages};

const DEEPEST_HEADING: usize = 6;
const BOLD_LINE: usize = DEEPEST_HEADING + 1;
const LABEL_LINE: usize = BOLD_LINE + 1;

#[derive(Debug, Default)]
pub struct Code {
    pub inline: Vec<String>,
    pub fenced: Vec<String>,
}

#[derive(Debug)]
struct Title<'a> {
    level: usize,
    words: &'a str,
}

#[derive(Debug)]
pub struct Section<'a> {
    pub title: &'a str,
    pub text: String,
    pub items: Vec<&'a str>,
}

#[derive(Debug, Default)]
struct Fences {
    open: Option<(char, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Fence,
    Fenced,
    Text,
}

impl Fences {
    fn read(&mut self, line: &str) -> Line {
        let Some((mark, length)) = self.open else {
            self.open = opening_fence(line);
            return if self.open.is_some() {
                Line::Fence
            } else {
                Line::Text
            };
        };
        let closes = fence(line).is_some_and(|(closing, closing_length)| {
            closing == mark && closing_length >= length && line.trim().chars().all(|c| c == mark)
        });
        if closes {
            self.open = None;
            Line::Fence
        } else {
            Line::Fenced
        }
    }
}

fn fence(line: &str) -> Option<(char, usize)> {
    let line = line.trim_start();
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let length = line.chars().take_while(|c| *c == mark).count();
    let info = &line[length..];
    (length >= 3 && !(mark == '`' && info.contains('`'))).then_some((mark, length))
}

fn opening_fence(line: &str) -> Option<(char, usize)> {
    fence(item(line).unwrap_or(line))
}

fn lines(text: &str) -> Vec<(&str, bool)> {
    let mut fences = Fences::default();
    text.lines()
        .map(|line| (line, fences.read(line)))
        .filter(|(_, kind)| *kind != Line::Fence)
        .map(|(line, kind)| (line, kind == Line::Fenced))
        .collect()
}

fn line_end(text: &str, from: usize) -> usize {
    text[from..]
        .find('\n')
        .map_or(text.len(), |found| from + found + 1)
}

fn unquoted(line: &str) -> &str {
    line.trim_start().trim_start_matches(['>', ' ']).trim()
}

fn paragraph_end(text: &str, from: usize) -> usize {
    let mut at = line_end(text, from);
    while at < text.len() {
        let end = line_end(text, at);
        let line = unquoted(&text[at..end]);
        let starts_a_block = line.is_empty()
            || title(line).is_some()
            || item(line).is_some()
            || opening_fence(line).is_some();
        if starts_a_block {
            break;
        }
        at = end;
    }
    at
}

pub fn without_html_comments(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut fences = Fences::default();
    let mut at = 0;
    while at < text.len() {
        let end = line_end(text, at);
        let starts_a_line = at == 0 || text[..at].ends_with('\n');
        if starts_a_line && fences.read(&text[at..end]) != Line::Text {
            kept.push_str(&text[at..end]);
            at = end;
            continue;
        }
        let line = &text[at..end];
        let mark = [line.find('`'), line.find("<!--")]
            .into_iter()
            .flatten()
            .min();
        let Some(before_mark) = mark else {
            kept.push_str(line);
            at = end;
            continue;
        };
        kept.push_str(&line[..before_mark]);
        at += before_mark;
        if text[at..].starts_with("<!--") {
            let is_block = kept
                .rsplit('\n')
                .next()
                .is_some_and(|line| line.trim().is_empty());
            let hidden_until = if is_block {
                text.len()
            } else {
                paragraph_end(text, at)
            };
            let closes = text[at..hidden_until].find("-->");
            if closes.is_none() && !is_block {
                kept.push_str("<!--");
                at += "<!--".len();
            } else {
                at = closes.map_or(text.len(), |found| at + found + "-->".len());
            }
        } else if text[at..].starts_with('`') {
            let (after, _) = after_ticks(&text[..paragraph_end(text, at)], at);
            kept.push_str(&text[at..after]);
            at = after;
        }
    }
    kept
}

fn ticks_at(line: &str, at: usize) -> usize {
    line[at..].bytes().take_while(|byte| *byte == b'`').count()
}

fn closing_ticks(line: &str, mut at: usize, ticks: usize) -> Option<usize> {
    loop {
        let run = at + line[at..].find('`')?;
        let length = ticks_at(line, run);
        if length == ticks {
            return Some(run);
        }
        at = run + length;
    }
}

fn after_ticks(text: &str, opens: usize) -> (usize, bool) {
    if text[..opens].ends_with('\\') {
        return (opens + 1, false);
    }
    let ticks = ticks_at(text, opens);
    let content = opens + ticks;
    closing_ticks(text, content, ticks).map_or((content, false), |closes| (closes + ticks, true))
}

fn code_spans(text: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut at = 0;
    while let Some(found) = text[at..].find('`') {
        let opens = at + found;
        let (after, is_code) = after_ticks(text, opens);
        if is_code {
            spans.push(opens..after);
        }
        at = after;
    }
    spans
}

pub fn code(text: &str) -> Code {
    let mut code = Code::default();
    for (line, fenced) in lines(text) {
        if fenced {
            code.fenced.push(line.trim().to_owned());
        } else {
            let spans = code_spans(line).into_iter();
            code.inline
                .extend(spans.map(|span| line[span].trim_matches('`').trim().to_owned()));
        }
    }
    code
}

pub fn with_code_masked(text: &str) -> String {
    let mut masked = text.to_owned();
    for span in code_spans(text) {
        masked.replace_range(span.clone(), &"`".repeat(span.len()));
    }
    masked
}

pub fn phrase_starts(text: &str, phrase: &str) -> Vec<usize> {
    text.match_indices(phrase)
        .map(|(at, _)| at)
        .filter(|at| {
            !text[..*at].ends_with(char::is_alphanumeric)
                && !text[at + phrase.len()..].starts_with(char::is_alphanumeric)
        })
        .collect()
}

pub fn on_one_line(text: &str) -> String {
    text.replace('\n', " ")
}

pub fn paragraphs(text: &str) -> Vec<String> {
    let mut paragraphs = vec![String::new()];
    for (line, fenced) in lines(text) {
        let line = unquoted(line);
        let alone = fenced || line.is_empty() || title(line).is_some();
        if alone || item(line).is_some() {
            paragraphs.push(String::new());
        }
        if !fenced && let Some(paragraph) = paragraphs.last_mut() {
            if !paragraph.is_empty() {
                paragraph.push('\n');
            }
            paragraph.push_str(line);
        }
        if alone {
            paragraphs.push(String::new());
        }
    }
    paragraphs.retain(|paragraph| !paragraph.is_empty());
    paragraphs
}

fn title(line: &str) -> Option<Title<'_>> {
    let line = line.trim();
    let hashes = line.bytes().take_while(|byte| *byte == b'#').count();
    let (level, words) = if (1..=DEEPEST_HEADING).contains(&hashes) {
        (hashes, line[hashes..].strip_prefix(' ')?)
    } else if let Some(bold) = bold(line) {
        (BOLD_LINE, bold)
    } else {
        let label = line.strip_suffix(':').filter(|_| item(line).is_none())?;
        (LABEL_LINE, label)
    };
    let words =
        words.trim_matches(|c: char| c.is_whitespace() || matches!(c, '#' | '*' | '_' | ':'));
    Some(Title { level, words })
}

fn bold(line: &str) -> Option<&str> {
    let line = line.strip_suffix(':').unwrap_or(line);
    ["**", "__"]
        .into_iter()
        .find_map(|mark| line.strip_prefix(mark)?.strip_suffix(mark))
        .filter(|words| !words.contains("**"))
}

pub fn item(line: &str) -> Option<&str> {
    let line = line.trim();
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let after_mark = if digits > 0 {
        line[digits..].strip_prefix(['.', ')'])?
    } else {
        line.strip_prefix(['-', '*', '+'])?
    };
    if !(after_mark.is_empty() || after_mark.starts_with(char::is_whitespace)) {
        return None;
    }
    let words = after_mark.trim_start();
    let words = ["[ ]", "[x]", "[X]"]
        .into_iter()
        .find_map(|task| words.strip_prefix(task))
        .unwrap_or(words);
    Some(words.trim())
}

pub fn sections<'a>(text: &'a str, titles: &[&str]) -> Vec<Section<'a>> {
    let mut sections: Vec<Section<'a>> = Vec::new();
    let mut inside: Option<usize> = None;
    for (line, _) in lines(text).into_iter().filter(|(_, fenced)| !fenced) {
        if let Some(title) = title(line) {
            if titles
                .iter()
                .any(|wanted| title.words.eq_ignore_ascii_case(wanted))
            {
                inside = Some(title.level);
                sections.push(Section {
                    title: line.trim(),
                    text: String::new(),
                    items: Vec::new(),
                });
                continue;
            }
            if inside.is_some_and(|level| title.level <= level) {
                inside = None;
            }
        } else if inside.is_some()
            && let Some(section) = sections.last_mut()
        {
            section
                .items
                .extend(item(line).filter(|words| !words.is_empty()));
        }
        if inside.is_some()
            && let Some(section) = sections.last_mut()
        {
            section.text.push_str(line);
            section.text.push('\n');
        }
    }
    sections
}
