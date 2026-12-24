use std::ops::Range;

use crate::holds::{holds_a_shell_command, is_after_a_data_field};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Quote {
    pub mark: u8,
    pub backslashes: usize,
}

impl Quote {
    pub fn at(text: &str, at: usize) -> Option<Quote> {
        let bytes = &text.as_bytes()[at..];
        let backslashes = bytes.iter().take_while(|byte| **byte == b'\\').count();
        let mark = *bytes.get(backslashes)?;
        matches!(mark, b'"' | b'\'' | b'`').then_some(Quote { mark, backslashes })
    }

    pub fn is_a_mark(char: char) -> bool {
        matches!(char, '"' | '\'' | '`')
    }

    pub fn is_literal_in_the_shell(self) -> bool {
        self.mark == b'\'' && self.backslashes == 0
    }

    pub fn len(self) -> usize {
        self.backslashes + 1
    }

    pub fn is_closed_by(self, met: Quote) -> bool {
        let written_for_one_backslash = self.backslashes + 1;
        met.mark == self.mark
            && met
                .backslashes
                .checked_sub(self.backslashes)
                .is_some_and(|more| more % (2 * written_for_one_backslash) == 0)
    }

    fn is_closed_after_a_literal_backslash(self, text: &str, met_at: usize, met: Quote) -> bool {
        self.is_literal_in_the_shell()
            && met.mark == self.mark
            && is_before_a_words_end(text, met_at + met.len())
    }

    pub fn closes(self, text: &str, from: usize) -> Option<usize> {
        let mut backslashes = 0;
        let mut perhaps = None;
        for (after, byte) in text.as_bytes()[from..].iter().enumerate() {
            if *byte == b'\\' {
                backslashes += 1;
                continue;
            }
            if *byte == b'\n' && perhaps.is_some() {
                return perhaps;
            }
            if *byte == self.mark {
                let met = Quote {
                    mark: self.mark,
                    backslashes,
                };
                let mark_at = from + after;
                if self.is_closed_by(met) {
                    return Some(mark_at - self.backslashes);
                }
                if perhaps.is_none()
                    && self.is_closed_after_a_literal_backslash(text, mark_at - backslashes, met)
                {
                    perhaps = Some(mark_at);
                }
            }
            backslashes = 0;
        }
        perhaps
    }
}

pub(crate) fn quote_in_a_literal(text: &str) -> Option<usize> {
    let after = text.strip_prefix('\'')?;
    let unescaped = after.trim_start_matches('\\');
    let rest = if unescaped.len() < after.len() && unescaped.starts_with('\'') {
        &unescaped[1..]
    } else {
        let quoted = unescaped.strip_prefix("\"'")?;
        quoted.trim_start_matches('\\').strip_prefix('"')?
    };
    rest.strip_prefix('\'').map(|rest| text.len() - rest.len())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Around {
    pub quote: Quote,
    marked_at: usize,
    pub is_inside_a_literal: bool,
}

impl Around {
    pub fn text_before(self, text: &str) -> &str {
        &text[..self.marked_at]
    }

    pub fn closes(self, text: &str, from: usize) -> Option<usize> {
        let mut end = self.quote.closes(text, from)?;
        while !self.is_inside_a_literal
            && self.quote.is_literal_in_the_shell()
            && let Some(written) = quote_in_a_literal(&text[end..])
        {
            end = self.quote.closes(text, end + written)?;
        }
        Some(end)
    }
}

struct Open {
    around: Around,
    goes_on_after_the_line: Option<bool>,
}

pub(crate) struct OpenQuote<'t> {
    text: &'t str,
    read_to: usize,
    open: Vec<Open>,
}

impl<'t> OpenQuote<'t> {
    pub fn new(text: &'t str) -> OpenQuote<'t> {
        OpenQuote {
            text,
            read_to: 0,
            open: Vec::new(),
        }
    }

    pub fn around(&mut self, at: usize) -> Option<Around> {
        let bytes = self.text.as_bytes();
        while self.read_to < at {
            match bytes[self.read_to] {
                b'\n' => self.ends_a_line(),
                b'\\' | b'"' | b'\'' => {
                    if let Some(written) = self.meets_a_quote_in_a_literal() {
                        self.read_to += written;
                        continue;
                    }
                    if let Some(backslashes) = self.backslashes_before_a_quote_in_a_literal() {
                        self.read_to += backslashes;
                        continue;
                    }
                    if let Some(quote) = Quote::at(self.text, self.read_to)
                        && quote.mark != b'`'
                    {
                        self.meets(quote);
                        self.read_to += quote.len();
                        continue;
                    }
                }
                _ => {}
            }
            self.read_to += 1;
        }
        self.open.last().map(|open| open.around)
    }

    fn quotes_outside(&self) -> impl Iterator<Item = Around> {
        self.open.iter().rev().skip(1).map(|open| open.around)
    }

    pub fn outside(&self) -> Option<Around> {
        self.quotes_outside().next()
    }

    pub fn is_closed_outside_by(&self, met: Quote) -> bool {
        self.quotes_outside()
            .any(|around| around.quote.is_closed_by(met))
    }

    pub fn has_a_literal_outside(&self) -> bool {
        self.quotes_outside()
            .any(|around| around.quote.is_literal_in_the_shell())
    }

    fn quotes_up_to(&self, around: Option<Around>) -> impl Iterator<Item = Around> {
        self.open
            .iter()
            .map(|open| open.around)
            .take_while(move |open| around.is_some_and(|last| open.marked_at <= last.marked_at))
    }

    pub fn starts_a_part(&self, escaped: Quote, around: Option<Around>) -> bool {
        let is_in_an_excerpt = around.is_none() && escaped.mark == b'"' && escaped.backslashes == 1;
        is_in_an_excerpt
            || self.quotes_up_to(around).any(|outer| {
                outer.quote.mark == escaped.mark
                    && escaped.backslashes == 2 * outer.quote.backslashes + 1
            })
    }

    pub fn is_in_a_literal_command(&self, around: Option<Around>) -> bool {
        self.quotes_up_to(around)
            .any(|outer| self.is_a_literal_command(outer))
            && !self
                .quotes_up_to(around)
                .any(|outer| outer.is_inside_a_literal)
    }

    fn is_a_literal_command(&self, around: Around) -> bool {
        around.quote.is_literal_in_the_shell()
            && holds_a_shell_command(around.text_before(self.text))
    }

    pub fn is_expanded_by_no_shell(&self) -> bool {
        self.open.iter().any(|open| {
            let before = open.around.text_before(self.text);
            is_after_a_data_field(before)
                || (open.around.quote.is_literal_in_the_shell() && !holds_a_shell_command(before))
        })
    }

    fn ends_a_line(&mut self) {
        let (text, from) = (self.text, self.read_to);
        let ended = self.open.iter_mut().position(|open| {
            let around = open.around;
            !*open.goes_on_after_the_line.get_or_insert_with(|| {
                around
                    .closes(text, from)
                    .is_some_and(|end| looks_like_a_close(text, end, around.quote))
            })
        });
        if let Some(ended) = ended {
            self.open.truncate(ended);
        }
    }

    fn backslashes_before_a_quote_in_a_literal(&self) -> Option<usize> {
        let rest = &self.text[self.read_to..];
        let quote = rest.trim_start_matches('\\');
        let backslashes = rest.len() - quote.len();
        if backslashes == 0 {
            return None;
        }
        quote_in_a_literal(quote)?;
        self.open
            .iter()
            .any(|open| self.is_a_literal_command(open.around))
            .then_some(backslashes)
    }

    fn meets_a_quote_in_a_literal(&mut self) -> Option<usize> {
        let written = quote_in_a_literal(&self.text[self.read_to..])?;
        let outer = self
            .open
            .iter()
            .map(|open| open.around)
            .find(|around| around.quote.is_literal_in_the_shell())?;
        if self.is_between_letters(self.read_to, written)
            || !holds_a_shell_command(outer.text_before(self.text))
        {
            return Some(written);
        }
        match self
            .open
            .iter()
            .position(|open| open.around.is_inside_a_literal)
        {
            Some(closed) => self.open.truncate(closed),
            None => self.opens(outer.quote, true),
        }
        Some(written)
    }

    fn opens(&mut self, quote: Quote, is_inside_a_literal: bool) {
        self.open.push(Open {
            around: Around {
                quote,
                marked_at: self.read_to,
                is_inside_a_literal,
            },
            goes_on_after_the_line: None,
        });
    }

    fn meets(&mut self, quote: Quote) {
        let (text, at) = (self.text, self.read_to);
        let closes_one = |is_closed: &dyn Fn(Quote) -> bool| {
            self.open
                .iter()
                .position(|open| is_closed(open.around.quote))
        };
        let closed = closes_one(&|open| open == quote)
            .or_else(|| closes_one(&|open| open.is_closed_by(quote)))
            .or_else(|| {
                closes_one(&|open| open.is_closed_after_a_literal_backslash(text, at, quote))
            });
        if let Some(closed) = closed {
            self.open.truncate(closed);
            return;
        }
        let is_inside_the_last = self
            .open
            .last()
            .is_none_or(|open| quote.backslashes >= open.around.quote.backslashes);
        if is_inside_the_last && !self.ends_a_word(quote) {
            self.opens(quote, false);
        }
    }

    fn is_between_letters(&self, at: usize, len: usize) -> bool {
        let bytes = self.text.as_bytes();
        let is_letter = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_alphanumeric);
        at > 0 && is_letter(at - 1) && is_letter(at + len)
    }

    fn ends_a_word(&self, quote: Quote) -> bool {
        let bytes = self.text.as_bytes();
        let is_after_a_letter = self.read_to > 0 && bytes[self.read_to - 1].is_ascii_alphanumeric();
        let is_before_a_space = bytes
            .get(self.read_to + 1)
            .is_none_or(u8::is_ascii_whitespace);
        quote.backslashes == 0
            && ((is_after_a_letter && is_before_a_space)
                || (quote.mark == b'\'' && self.is_between_letters(self.read_to, 1)))
    }
}

pub(crate) fn is_before_a_words_end(text: &str, at: usize) -> bool {
    text[at..]
        .chars()
        .next()
        .is_none_or(|next| next.is_whitespace() || ";&|<>)]},".contains(next))
}

pub(crate) fn looks_like_an_opening(text: &str, quote: &Range<usize>) -> bool {
    text[..quote.start].ends_with([' ', '\t']) && !is_before_a_words_end(text, quote.end)
}

fn looks_like_a_close(text: &str, at: usize, quote: Quote) -> bool {
    let after = at + quote.len();
    is_before_a_words_end(text, after)
        || (!text[..at].ends_with([' ', '\t'])
            && text[after..].starts_with(['"', '\'', '\\', '$', '.', ':', '+', '`']))
}
