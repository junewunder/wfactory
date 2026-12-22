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
    pub items: Vec<&'a str>,
    pub paragraphs: Vec<Vec<&'a str>>,
}

#[derive(Debug, Clone, Copy)]
enum LineAbove {
    Apart,
    Item,
    Paragraph,
}

pub fn without_html_comments(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, comment)) = rest.split_once("<!--") {
        kept.push_str(before);
        rest = comment.split_once("-->").map_or("", |(_, after)| after);
    }
    kept.push_str(rest);
    kept
}

fn fence(line: &str) -> Option<(char, usize)> {
    let line = line.trim_start();
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let length = line.chars().take_while(|c| *c == mark).count();
    let info = &line[length..];
    (length >= 3 && !(mark == '`' && info.contains('`'))).then_some((mark, length))
}

fn lines(text: &str) -> Vec<(&str, bool)> {
    let mut open: Option<(char, usize)> = None;
    let mut lines = Vec::new();
    for line in text.lines() {
        match (open, fence(line)) {
            (None, Some(opens)) => open = Some(opens),
            (Some((mark, length)), Some((closing, closing_length)))
                if closing == mark
                    && closing_length >= length
                    && line.trim().chars().all(|c| c == mark) =>
            {
                open = None;
            }
            (inside, _) => lines.push((line, inside.is_some())),
        }
    }
    lines
}

fn split_inline_code(line: &str) -> Vec<(&str, bool)> {
    let mut parts = Vec::new();
    let mut from = 0;
    let mut at = 0;
    while let Some(found) = line[at..].find('`') {
        let opens = at + found;
        let ticks = ticks_at(line, opens);
        let content = opens + ticks;
        let Some(closes) = closing_ticks(line, content, ticks) else {
            at = content;
            continue;
        };
        parts.push((&line[from..opens], false));
        parts.push((line[content..closes].trim(), true));
        from = closes + ticks;
        at = from;
    }
    parts.push((&line[from..], false));
    parts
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

pub fn code(text: &str) -> Code {
    let mut code = Code::default();
    for (line, fenced) in lines(text) {
        if fenced {
            code.fenced.push(line.trim().to_owned());
        } else {
            let spans = split_inline_code(line);
            code.inline.extend(
                spans
                    .into_iter()
                    .filter(|(_, is_code)| *is_code)
                    .map(|(span, _)| span.to_owned()),
            );
        }
    }
    code
}

pub fn prose_of(line: &str) -> String {
    split_inline_code(line)
        .into_iter()
        .map(|(part, is_code)| if is_code { "`" } else { part })
        .collect()
}

pub fn paragraphs(text: &str) -> Vec<String> {
    let mut paragraphs = vec![String::new()];
    for (line, fenced) in lines(text) {
        let quoted = line.trim_start().trim_start_matches(['>', ' ']);
        let line = quoted.trim();
        let alone = fenced || line.is_empty() || title(line).is_some();
        if alone || item(line).is_some() {
            paragraphs.push(String::new());
        }
        if !fenced && let Some(paragraph) = paragraphs.last_mut() {
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(&prose_of(line));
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

fn item(line: &str) -> Option<&str> {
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
    let mut above = LineAbove::Apart;
    for (line, _) in lines(text).into_iter().filter(|(_, fenced)| !fenced) {
        if let Some(title) = title(line) {
            above = LineAbove::Apart;
            if titles
                .iter()
                .any(|wanted| title.words.eq_ignore_ascii_case(wanted))
            {
                inside = Some(title.level);
                sections.push(Section {
                    title: line.trim(),
                    items: Vec::new(),
                    paragraphs: Vec::new(),
                });
            } else if inside.is_some_and(|level| title.level <= level) {
                inside = None;
            }
        } else if line.trim().is_empty() {
            above = LineAbove::Apart;
        } else if inside.is_some()
            && let Some(section) = sections.last_mut()
        {
            if let Some(words) = item(line) {
                above = LineAbove::Item;
                section
                    .items
                    .extend(Some(words).filter(|words| !words.is_empty()));
                continue;
            }
            match (above, section.paragraphs.last_mut()) {
                (LineAbove::Item, _) => {}
                (LineAbove::Paragraph, Some(paragraph)) => paragraph.push(line.trim()),
                _ => {
                    above = LineAbove::Paragraph;
                    section.paragraphs.push(vec![line.trim()]);
                }
            }
        }
    }
    sections
}
