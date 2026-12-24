use std::ops::Range;
use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::holds::holds_a_shell_command;
use crate::quotes::{OpenQuote, Quote};
use crate::shape::pattern;

const SECRET_ENDINGS: [&str; 4] = ["TOKEN", "KEY", "SECRET", "PASSWORD"];
const KEY: &str = "KEY";
const QUOTE_IN_A_LITERAL: &str = r"'\''";
const QUOTES_IN_A_LITERAL: [&str; 2] = [QUOTE_IN_A_LITERAL, r#"'"'"'"#];
const ENDS_A_COMMAND: [char; 8] = [';', '&', '|', '<', '>', '(', ')', '`'];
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
static LINE_END: LazyLock<Regex> = LazyLock::new(|| pattern(r"[\n\r]|\\+[nr]"));
static JSON_LITERAL: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(-?[0-9][0-9.eE+-]*|true|false|null|\(hidden\))(?:[\s,\]}\\]|$)"));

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
            byte if byte.is_ascii_whitespace() => return at,
            b'$' if rest.starts_with("${") => {
                let line = rest.lines().next().unwrap_or(rest);
                at += line.find('}').map_or(2, |end| end + 1)
            }
            b'\\' | b'"' | b'\'' => match Quote::at(text, at) {
                Some(quote) if Some(quote) == around => return at,
                Some(quote) if quote.backslashes > 0 => at += quote.len(),
                Some(quote) => at = end_of_quoted_part(text, at, quote, around),
                None => {
                    let escaped = rest.trim_start_matches('\\');
                    match escaped.chars().next() {
                        None | Some('\n' | '\r') => return at,
                        Some('n' | 'r' | 't') if around.is_some() => return at,
                        Some(char) => at += rest.len() - escaped.len() + char.len_utf8(),
                    }
                }
            },
            _ => at += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    at
}

fn end_of_quoted_part(text: &str, at: usize, quote: Quote, around: Option<Quote>) -> usize {
    let inside = at + quote.len();
    let closes_an_earlier_line = text[inside..]
        .chars()
        .next()
        .is_none_or(|next| next.is_whitespace() || ENDS_A_COMMAND.contains(&next));
    if closes_an_earlier_line {
        return inside;
    }
    let line = text[inside..]
        .find('\n')
        .map_or(text.len(), |end| inside + end);
    quote
        .closes(&text[..line], inside)
        .filter(|end| around.is_none_or(|around| around.closes(&text[..*end], inside).is_none()))
        .map_or(inside, |end| end + quote.len())
}

fn ends_after_its_own_quote(rest: &str) -> bool {
    rest.starts_with(ENDS_A_COMMAND) || NEXT_ASSIGNMENT.is_match(rest) || ENDS_A_LIST.is_match(rest)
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
    if around == Some(quote)
        && written == Written::ToTheShell
        && let Some(next) = Quote::at(text, start)
        && next.backslashes == 0
        && next.mark != quote.mark
    {
        return quoted_value(text, start, next, None, written);
    }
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
    let may_go_on = written == Written::ToTheShell && quote.backslashes == 0;
    if may_go_on && !ends_after_its_own_quote(&text[after..]) {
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

fn end_of_line(text: &str, from: usize) -> usize {
    LINE_END
        .find_at(text, from)
        .map_or(text.len(), |found| found.start())
}

fn end_of_the_quote(text: &str, quote: Quote, from: usize) -> usize {
    let line_end = end_of_line(text, from);
    let line = &text[..line_end];
    let mut end = quote.closes(line, from);
    while let Some(at) = end
        && quote.is_literal_in_the_shell()
        && let Some(written) = QUOTES_IN_A_LITERAL
            .iter()
            .find(|written| line[at..].starts_with(**written))
    {
        end = quote.closes(line, at + written.len());
    }
    end.unwrap_or(line_end)
}

fn quoted_inside_a_literal(text: &str, from: usize) -> Range<usize> {
    let end = text[from..].find(QUOTE_IN_A_LITERAL);
    from..end.map_or_else(|| end_of_line(text, from), |end| from + end)
}

fn bare_value(
    text: &str,
    at: usize,
    around: Option<(Quote, usize)>,
    is_assigned: bool,
) -> Option<Range<usize>> {
    if text[at..].starts_with("$(") || text[at..].starts_with("${{") {
        return None;
    }
    let word_end = end_of_word(text, at, around.map(|(quote, _)| quote));
    if word_end == at || is_a_reference(&text[at..word_end]) {
        return None;
    }
    let quote_end = around
        .filter(|_| is_assigned)
        .filter(|(quote, opened)| !holds_a_shell_command(&text[..*opened - quote.len()]))
        .map(|(quote, _)| end_of_the_quote(text, quote, at));
    Some(at..quote_end.map_or(word_end, |end| end.max(word_end)))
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
            let is_assigned = written == Written::ToTheShell && found.get(4).is_some();
            let json_literal = found
                .get(2)
                .and_then(|_| JSON_LITERAL.captures(&text[at..])?.get(1));
            let secret = match (Quote::at(text, at), json_literal) {
                _ if is_assigned && text[at..].starts_with(QUOTE_IN_A_LITERAL) => {
                    let from = at + QUOTE_IN_A_LITERAL.len();
                    Some(quoted_inside_a_literal(text, from))
                }
                _ if is_assigned && text[..named_at].ends_with(QUOTE_IN_A_LITERAL) => {
                    let line = &text[..end_of_line(text, at)];
                    Some(quoted_inside_a_literal(line, at))
                }
                (_, Some(literal)) => Some(at..at + literal.len()),
                (Some(own), None) => quoted_value(text, at, own, quote, written),
                (None, None) => bare_value(text, at, around, is_assigned),
            }
            .filter(|range| !text[range.clone()].trim().is_empty())?;
            hidden_to = secret.end;
            Some(secret)
        })
        .collect()
}
