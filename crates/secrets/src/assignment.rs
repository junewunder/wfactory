use std::ops::Range;
use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::holds::holds_a_shell_command;
use crate::quotes::{Around, OpenQuote, Quote, quote_in_a_literal};
use crate::shape::pattern;

const SECRET_ENDINGS: [&str; 4] = ["TOKEN", "KEY", "SECRET", "PASSWORD"];
const KEY: &str = "KEY";
const ENDS_A_COMMAND: [char; 8] = [';', '&', '|', '<', '>', '(', ')', '`'];
const LOWER_KEYS: [&str; 5] = ["_key", "-key", ".key", "apikey", "Key"];

static NAMED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?xi)
        ([A-Z0-9_.-]*(?:TOKEN|KEY|SECRET|PASSWORD))
        ('\\+''|'\\*"'\\*"'|\\*["'`])? \]?
        ([\ \t]*) (:=|=>|=|:)? ([\ \t]*)
        "#,
    )
});
static TYPE_THEN_VALUE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(?:&(?:'\w+[ ])?)?[A-Za-z_][\w.:<>\[\]&]*[ \t]+=[ \t]+"));
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"^(?:\$[A-Za-z_]\w*|\$\{[A-Za-z_]\w*\}|\$[0-9@*#]|\{[\w.]*\}|\$\([^)]*|(?s:\$\(.*\))|\$\{\{[^}]*|(?s:\$\{\{.*\}\}))$",
    )
});
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(?:\$\{[A-Za-z_]\w*\}|\{[\w.]*\}|(?s:\$\{\{.*\}\}))$"));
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

pub(crate) fn is_a_placeholder(value: &str) -> bool {
    PLACEHOLDER.is_match(value)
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
    let is_apart = !found[5].is_empty();
    let is_bare = !spaced && !quoted_name;
    let value = &text[found.get(0)?.end()..];
    match found.get(4).map(|sign| sign.as_str()) {
        None => (name.starts_with("--") && spaced && !quoted_name && !value.starts_with('-'))
            .then_some(Written::ToTheShell),
        Some("=" | "=>") if is_bare => (!is_apart).then_some(Written::ToTheShell),
        Some("=") if !is_apart && value.starts_with(['=', '~']) => None,
        Some("=>") if !quoted_name => None,
        Some(":") if !is_apart && (value.starts_with(':') || value.starts_with("//")) => None,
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

fn value_after_the_close(text: &str, start: usize) -> Option<Range<usize>> {
    match Quote::at(text, start) {
        Some(next) if next.backslashes == 0 => {
            quoted_value(text, start, next, None, Written::ToTheShell)
        }
        _ if closes_what_is_around(text, start) => None,
        _ => bare_value(text, start, None, true),
    }
}

fn quoted_value(
    text: &str,
    at: usize,
    quote: Quote,
    around: Option<Around>,
    written: Written,
) -> Option<Range<usize>> {
    let start = at + quote.len();
    let quote_around = around.map(|around| around.quote);
    if quote_around == Some(quote) {
        return value_after_the_close(text, start);
    }
    let is_run_by_the_shell =
        written == Written::ToTheShell && quote.mark == b'`' && quote.backslashes == 0;
    if is_run_by_the_shell {
        return None;
    }
    let end = match closing_or_end_of_line(text, start, quote, around) {
        Ends::AtItsClose(end) => end,
        Ends::Unclosed(end) => return Some(start..end),
    };
    let after = end + quote.len();
    let may_go_on = written == Written::ToTheShell && quote.backslashes == 0;
    if may_go_on && !ends_after_its_own_quote(&text[after..]) {
        let word_end = end_of_word(text, after, quote_around);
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

pub(crate) enum Ends {
    AtItsClose(usize),
    Unclosed(usize),
}

pub(crate) fn closing_or_end_of_line(
    text: &str,
    from: usize,
    quote: Quote,
    around: Option<Around>,
) -> Ends {
    let limit = around.and_then(|around| around.closes(text, from));
    match quote.closes(text, from) {
        Some(end) if limit.is_none_or(|limit| end < limit) => Ends::AtItsClose(end),
        _ => {
            let line_end = end_of_line(text, from);
            Ends::Unclosed(limit.map_or(line_end, |limit| limit.min(line_end)))
        }
    }
}

fn end_of_line(text: &str, from: usize) -> usize {
    LINE_END
        .find_at(text, from)
        .map_or(text.len(), |found| found.start())
}

fn quoted_inside_a_literal(text: &str, from: usize) -> Range<usize> {
    let end = text[from..].find('\'');
    from..end.map_or_else(|| end_of_line(text, from), |end| from + end)
}

pub(crate) fn is_written_literally(text: &str, around: Option<Around>) -> bool {
    around.is_some_and(|around| {
        around.quote.is_literal_in_the_shell() && !holds_a_shell_command(around.text_before(text))
    })
}

fn bare_value(
    text: &str,
    at: usize,
    around: Option<Around>,
    has_a_sign: bool,
) -> Option<Range<usize>> {
    let word_end = end_of_word(text, at, around.map(|around| around.quote));
    let data = around
        .filter(|_| has_a_sign)
        .filter(|around| !holds_a_shell_command(around.text_before(text)));
    let line_end = end_of_line(text, at);
    let end = data.map_or(word_end, |around| {
        around
            .closes(&text[..line_end], at)
            .unwrap_or(line_end)
            .max(word_end)
    });
    let is_judged_whole = data.is_some_and(|around| !around.text_before(text).trim().is_empty());
    let is_from_elsewhere = if is_judged_whole {
        is_a_reference(&text[at..end])
    } else {
        text[at..].starts_with("$(")
            || text[at..].starts_with("${{")
            || is_a_reference(&text[at..word_end])
    };
    (end > at && (is_written_literally(text, around) || !is_from_elsewhere)).then_some(at..end)
}

fn value_from_a_literal(
    text: &str,
    at: usize,
    around: Option<Around>,
    has_a_sign: bool,
) -> Option<Range<usize>> {
    let from = at + quote_in_a_literal(&text[at..])?;
    match around {
        Some(around) if around.is_inside_a_literal => value_after_the_close(text, from),
        Some(_) if has_a_sign && is_written_literally(text, around) => {
            bare_value(text, at, around, has_a_sign)
        }
        _ => Some(quoted_inside_a_literal(text, from)),
    }
}

pub(crate) fn secrets_in(text: &str) -> Vec<Range<usize>> {
    let mut open = OpenQuote::new(text);
    let mut hidden_to = 0;
    NAMED
        .captures_iter(text)
        .filter(|found| names_a_secret(&found[1]))
        .filter_map(|found| {
            let written = how_written(&found, text)?;
            let sign = found.get(4).map(|sign| sign.as_str());
            let is_an_arrow_in_a_value = written == Written::ToTheShell && sign == Some("=>");
            let named_to = found.get(0)?.end() - usize::from(is_an_arrow_in_a_value);
            if named_to < hidden_to {
                return None;
            }
            let at = match TYPE_THEN_VALUE.find(&text[named_to..]) {
                Some(annotated) if sign == Some(":") => named_to + annotated.end(),
                _ => named_to,
            };
            let around = open.around(at);
            let has_a_sign = sign.is_some();
            let json_literal = found
                .get(2)
                .and_then(|_| JSON_LITERAL.captures(&text[at..])?.get(1));
            let secret = match (Quote::at(text, at), json_literal) {
                _ if quote_in_a_literal(&text[at..]).is_some() => {
                    value_from_a_literal(text, at, around, has_a_sign)
                }
                (_, Some(literal)) => Some(at..at + literal.len()),
                (Some(own), None) => quoted_value(text, at, own, around, written),
                (None, None) => bare_value(text, at, around, has_a_sign),
            }
            .filter(|range| !text[range.clone()].trim().is_empty())?;
            hidden_to = secret.end;
            Some(secret)
        })
        .collect()
}
