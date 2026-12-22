use std::ops::Range;

use super::{Fences, LABEL_LINE, Line, item, line_end, title, unquoted};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Heading(usize),
    Item,
    Text,
    Fenced,
}

#[derive(Debug)]
struct Block {
    range: Range<usize>,
    kind: Kind,
    indent: usize,
    is_quoted: bool,
    words: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockQuotes {
    Read,
    Skipped,
}

#[derive(Debug)]
pub struct Passage<'a> {
    pub text: &'a str,
    pub opens: String,
}

impl Kind {
    fn of(words: &str) -> Kind {
        match title(words) {
            Some(title) if title.level < LABEL_LINE => Kind::Heading(title.level),
            _ if item(words).is_some() => Kind::Item,
            _ => Kind::Text,
        }
    }
}

impl Block {
    fn goes_on_with(&self, kind: Kind, is_quoted: bool) -> bool {
        match kind {
            Kind::Heading(_) | Kind::Item => false,
            Kind::Fenced => self.kind == Kind::Fenced,
            Kind::Text => {
                matches!(self.kind, Kind::Item | Kind::Text) && (self.is_quoted || !is_quoted)
            }
        }
    }

    fn covers(&self, rest: &[Block]) -> usize {
        let within = rest
            .iter()
            .take_while(|next| !self.is_quoted || next.is_quoted);
        match self.kind {
            Kind::Heading(level) => within
                .take_while(|next| {
                    next.is_quoted != self.is_quoted
                        || !matches!(next.kind, Kind::Heading(other) if other <= level)
                })
                .count(),
            Kind::Item => within.take_while(|next| next.indent > self.indent).count(),
            Kind::Text if self.words.ends_with(':') => match rest.first() {
                Some(first) if first.kind == Kind::Item => within
                    .take_while(|next| next.kind == Kind::Item || next.indent > first.indent)
                    .count(),
                Some(first) if !matches!(first.kind, Kind::Heading(_)) => within.take(1).count(),
                _ => 0,
            },
            Kind::Text | Kind::Fenced => 0,
        }
    }
}

fn blocks(text: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut fences = Fences::default();
    let mut is_open = false;
    let mut at = 0;
    while at < text.len() {
        let range = at..line_end(text, at);
        at = range.end;
        let line = &text[range.clone()];
        let is_fenced = fences.read(line) != Line::Text;
        let words = unquoted(line);
        if words.is_empty() && !is_fenced {
            is_open = false;
            continue;
        }
        let kind = if is_fenced {
            Kind::Fenced
        } else {
            Kind::of(words)
        };
        let is_quoted = !is_fenced && line.trim_start().starts_with('>');
        let last = blocks
            .last_mut()
            .filter(|last| is_open && last.goes_on_with(kind, is_quoted));
        if let Some(last) = last {
            last.range.end = range.end;
            last.words.push('\n');
            last.words.push_str(words);
        } else {
            let inside = line.trim_start_matches('>');
            blocks.push(Block {
                range,
                kind,
                indent: inside.len() - inside.trim_start().len(),
                is_quoted,
                words: item(words)
                    .filter(|_| kind == Kind::Item)
                    .unwrap_or(words)
                    .to_owned(),
            });
        }
        is_open = true;
    }
    blocks
}

pub fn passages(text: &str, quotes: BlockQuotes, marks: impl Fn(&str) -> bool) -> Vec<Passage<'_>> {
    let blocks = blocks(text);
    let mut rest = blocks.as_slice();
    let mut passages = Vec::new();
    while let Some((first, after)) = rest.split_first() {
        rest = after;
        let is_read = first.kind != Kind::Fenced
            && (quotes == BlockQuotes::Read || !first.is_quoted)
            && marks(&first.words);
        if is_read {
            let (covered, uncovered) = after.split_at(first.covers(after));
            let end = covered.last().unwrap_or(first).range.end;
            passages.push(Passage {
                text: text[first.range.start..end].trim(),
                opens: first.words.clone(),
            });
            rest = uncovered;
        }
    }
    passages
}
