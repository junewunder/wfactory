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

    pub fn closes(self, text: &str, from: usize) -> Option<usize> {
        let mut backslashes = 0;
        for (after, byte) in text.as_bytes()[from..].iter().enumerate() {
            if *byte == b'\\' {
                backslashes += 1;
                continue;
            }
            if *byte == self.mark && backslashes == self.backslashes {
                return Some(from + after - backslashes);
            }
            backslashes = 0;
        }
        None
    }
}

pub(crate) struct OpenQuote<'t> {
    text: &'t str,
    read_to: usize,
    open: Vec<(Quote, usize)>,
}

impl<'t> OpenQuote<'t> {
    pub fn new(text: &'t str) -> OpenQuote<'t> {
        OpenQuote {
            text,
            read_to: 0,
            open: Vec::new(),
        }
    }

    pub fn around(&mut self, at: usize) -> Option<(Quote, usize)> {
        let bytes = self.text.as_bytes();
        while self.read_to < at {
            match bytes[self.read_to] {
                b'\n' => self.open.clear(),
                b'\\' | b'"' | b'\'' => {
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
        self.open.last().copied()
    }

    fn meets(&mut self, quote: Quote) {
        if let Some(closed) = self.open.iter().position(|(open, _)| *open == quote) {
            self.open.truncate(closed);
            return;
        }
        let is_inside_the_last = self
            .open
            .last()
            .is_none_or(|(open, _)| quote.backslashes >= open.backslashes);
        if is_inside_the_last && !self.is_an_apostrophe(quote) {
            self.open.push((quote, self.read_to + quote.len()));
        }
    }

    fn is_an_apostrophe(&self, quote: Quote) -> bool {
        let bytes = self.text.as_bytes();
        let is_letter = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_alphanumeric);
        quote.mark == b'\''
            && quote.backslashes == 0
            && self.read_to > 0
            && is_letter(self.read_to - 1)
            && is_letter(self.read_to + 1)
    }
}
