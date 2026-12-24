use std::ops::Range;
use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::holds::Holds;
use crate::quotes::{OpenQuote, Quote};
use crate::shape::pattern;

const SECRET_ENDINGS: [&str; 4] = ["TOKEN", "KEY", "SECRET", "PASSWORD"];
const KEY: &str = "KEY";
const QUOTE_IN_A_LITERAL: &str = r"'\''";
const LOWER_KEYS: [&str; 5] = ["_key", "-key", ".key", "apikey", "Key"];

static NAMED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?xi)
        ([A-Z0-9_.-]*(?:TOKEN|KEY|SECRET|PASSWORD))
        (\\*["'`])? \]?
        ([\ \t]*) (:=|=>|=|:)? ([\ \t]*)
        "#,
    )
});
static TYPE_THEN_VALUE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(?:&(?:'\w+[ ])?)?[A-Za-z_][\w.:<>\[\]&]*[ \t]+=[ \t]+"));
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"^(?:\$[A-Za-z_]\w*|\$\{[A-Za-z_]\w*\}|\$[0-9@*#]|\{[\w.]*\}|(?s:\$\(.*)|(?s:\$\{\{.*))$",
    )
});
static NEXT_ASSIGNMENT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"^,(?:[\s\\"'`)\]}]|$|[\w.-]+[=:])"#));
static ENDS_A_LIST: LazyLock<Regex> = LazyLock::new(|| pattern(r#"^[\]}]+(?:[\s\\"'`,;)&|]|$)"#));
static ENDS_A_WHOLE_QUOTE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"&[\w.-]+=|\n|\\+[nr]|[ \t]+[\w.-]+="));

pub fn names_a_secret(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    SECRET_ENDINGS.iter().any(|ending| {
        upper.ends_with(ending)
            && (*ending != KEY
                || name.ends_with(KEY)
                || (name.len() > KEY.len() && LOWER_KEYS.iter().any(|lower| name.ends_with(lower))))
    })
}

pub(crate) fn is_a_reference(value: &str) -> bool {
    REFERENCE.is_match(value)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Written {
    ToTheShell,
    AsData,
}

fn how_written(found: &Captures<'_>, text: &str) -> Option<Written> {
    let name = found.get(1)?.as_str();
    let quoted_name = found.get(2).is_some();
    let spaced = !found[3].is_empty();
    let value = &text[found.get(0)?.end()..];
    match found.get(4).map(|sign| sign.as_str()) {
        None => (name.starts_with("--") && spaced && !quoted_name && !value.starts_with('-'))
            .then_some(Written::ToTheShell),
        Some("=") if value.starts_with(['=', '~']) => None,
        Some("=") if spaced || quoted_name => Some(Written::AsData),
        Some("=") => found[5].is_empty().then_some(Written::ToTheShell),
        Some("=>") => quoted_name.then_some(Written::AsData),
        Some(":") if value.starts_with(':') || value.starts_with("//") => None,
        _ => Some(Written::AsData),
    }
}

fn end_of_word(text: &str, from: usize, around: Option<Quote>) -> usize {
    let bytes = text.as_bytes();
    let mut at = from;
    while at < bytes.len() {
        let rest = &text[at..];
        match bytes[at] {
            b';' | b'&' | b'|' | b'<' | b'>' | b'(' | b')' | b'`' => return at,
            byte if byte.is_ascii_whitespace() => return at,
            b'$' if rest.starts_with("${") => {
                at += rest.find('}').map_or(rest.len(), |end| end + 1)
            }
            b',' if NEXT_ASSIGNMENT.is_match(rest) => return at,
            b']' | b'}' if ENDS_A_LIST.is_match(rest) => return at,
            b'\\' | b'"' | b'\'' => match Quote::at(text, at) {
                Some(quote) if Some(quote) == around => return at,
                Some(quote) if quote.backslashes > 0 && around.is_some() => return at,
                Some(quote) if quote.backslashes > 0 => at += quote.len(),
                Some(quote) => {
                    let line = rest.find('\n').map_or(text.len(), |end| at + end);
                    at = quote
                        .closes(&text[..line], at + 1)
                        .map_or(at + 1, |end| end + 1);
                }
                None => {
                    let escaped = rest.trim_start_matches('\\');
                    match escaped.chars().next() {
                        None | Some('n' | 'r' | 't' | '\n' | '\r') => return at,
                        Some(char) => at += rest.len() - escaped.len() + char.len_utf8(),
                    }
                }
            },
            _ => at += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    at
}

fn closes_what_is_around(text: &str, quote_end: usize) -> bool {
    text[quote_end..]
        .chars()
        .next()
        .is_none_or(|next| next.is_whitespace() || ")]},;+|&.:\\".contains(next))
}

fn quoted_value(
    text: &str,
    at: usize,
    quote: Quote,
    around: Option<Quote>,
    written: Written,
) -> Option<Range<usize>> {
    let start = at + quote.len();
    if around == Some(quote) && closes_what_is_around(text, start) {
        return None;
    }
    let is_run_by_the_shell =
        written == Written::ToTheShell && quote.mark == b'`' && quote.backslashes == 0;
    if is_run_by_the_shell {
        return None;
    }
    let Some(end) = quote.closes(text, start) else {
        return Some(start..text.len());
    };
    let after = end + quote.len();
    if written == Written::ToTheShell && quote.backslashes == 0 {
        let word_end = end_of_word(text, after, around);
        if word_end > after {
            return Some(at..word_end);
        }
    }
    let is_literal = match quote.mark {
        b'\'' => quote.backslashes == 0 && around.is_none(),
        _ => written == Written::AsData && quote.backslashes == 0,
    };
    (is_literal || !is_a_reference(&text[start..end])).then_some(start..end)
}

fn is_cut_inside_a_word(rest: &str) -> bool {
    let after = rest.trim_start_matches([';', '&', '|', '<', '>', '(', ')', '`']);
    after.len() < rest.len()
        && after
            .chars()
            .next()
            .is_some_and(|next| !next.is_whitespace() && !"\"'\\,.:".contains(next))
}

fn end_of_the_quote(text: &str, quote: Quote, from: usize) -> usize {
    let mut end = quote.closes(text, from);
    while let Some(at) = end
        && quote.is_literal_in_the_shell()
        && text[at..].starts_with(QUOTE_IN_A_LITERAL)
    {
        end = quote.closes(text, at + QUOTE_IN_A_LITERAL.len());
    }
    let end = end.unwrap_or(text.len());
    ENDS_A_WHOLE_QUOTE
        .find(&text[from..end])
        .map_or(end, |found| from + found.start())
}

fn bare_value(
    text: &str,
    at: usize,
    around: Option<(Quote, usize)>,
    named_at: usize,
    written: Written,
) -> Option<Range<usize>> {
    if text[at..].starts_with("$(") || text[at..].starts_with("${{") {
        return None;
    }
    let word_end = end_of_word(text, at, around.map(|(quote, _)| quote));
    if is_a_reference(&text[at..word_end]) {
        return None;
    }
    let whole_quote = around
        .filter(|(_, opened)| written == Written::ToTheShell && *opened == named_at)
        .filter(
            |(quote, opened)| match Holds::of_the_quote_after(&text[..*opened - quote.len()]) {
                Holds::OneAssignment => true,
                Holds::Command => false,
                Holds::Message => word_end > at && is_cut_inside_a_word(&text[word_end..]),
            },
        )
        .map(|(quote, _)| end_of_the_quote(text, quote, at));
    Some(at..whole_quote.map_or(word_end, |end| end.max(word_end)))
}

pub(crate) fn secrets_in(text: &str) -> Vec<Range<usize>> {
    let mut open = OpenQuote::new(text);
    let mut hidden_to = 0;
    NAMED
        .captures_iter(text)
        .filter(|found| names_a_secret(&found[1]))
        .filter_map(|found| {
            let written = how_written(&found, text)?;
            let named_at = found.get(0)?.start();
            let named_to = found.get(0)?.end();
            if named_to < hidden_to {
                return None;
            }
            let at = match TYPE_THEN_VALUE.find(&text[named_to..]) {
                Some(annotated) if &found[4] == ":" => named_to + annotated.end(),
                _ => named_to,
            };
            let around = open.around(at);
            let quote = around.map(|(quote, _)| quote);
            let secret = match Quote::at(text, at) {
                Some(own) => quoted_value(text, at, own, quote, written),
                None => bare_value(text, at, around, named_at, written),
            }
            .filter(|range| !text[range.clone()].trim().is_empty())?;
            hidden_to = secret.end;
            Some(secret)
        })
        .collect()
}
