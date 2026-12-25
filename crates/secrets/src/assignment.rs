use std::ops::Range;
use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::holds::holds_a_shell_command;
use crate::quotes::{
    Around, OpenQuote, Quote, is_before_a_words_end, looks_like_an_opening, quote_in_a_literal,
};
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
static NEXT_IN_A_LIST: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"^,(?:\s|\\+[nrt])*(\\*["'][^\-])"#));
static NEXT_ASSIGNMENT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"^,(?:[\s\\"'`)\]}]|$|[\w.-]+[=:])"#));
static ENDS_A_LIST: LazyLock<Regex> = LazyLock::new(|| pattern(r#"^[\]}]+(?:[\s\\"'`,;)&|]|$)"#));
static LINE_END: LazyLock<Regex> = LazyLock::new(|| pattern(r"[\n\r]|\\+[nr]"));
static WRITTEN_WHITE_SPACE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\\+[nrt]"));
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
pub(crate) enum Written {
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
        None if quoted_name => value_after_a_flag_in_a_list(found, text).map(|_| Written::AsData),
        None => (name.starts_with("--") && spaced && !value.starts_with('-'))
            .then_some(Written::ToTheShell),
        Some("=" | "=>") if is_bare => (!is_apart).then_some(Written::ToTheShell),
        Some("=") if !is_apart && value.starts_with(['=', '~']) => None,
        Some("=>") if !quoted_name => None,
        Some(":") if !is_apart && (value.starts_with(':') || value.starts_with("//")) => None,
        _ => Some(Written::AsData),
    }
}

fn value_after_a_flag_in_a_list(found: &Captures<'_>, text: &str) -> Option<usize> {
    let name = found.get(1)?;
    let is_a_quoted_flag =
        name.as_str().starts_with("--") && text[..name.start()].ends_with(Quote::is_a_mark);
    let named_to = found.get(0)?.end();
    let value = NEXT_IN_A_LIST
        .captures(&text[named_to..])
        .filter(|_| is_a_quoted_flag && found.get(2).is_some() && found.get(4).is_none())?
        .get(1)?;
    Some(named_to + value.start())
}

fn end_of_word(text: &str, from: usize, around: Option<Around>, open: &OpenQuote<'_>) -> usize {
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
            b'\''
                if let Some(written) = quote_in_a_literal(rest)
                    && open.is_in_a_literal_command(around) =>
            {
                at = end_of_part_in_a_literal(text, at + written);
            }
            b'\\' | b'"' | b'\'' => match Quote::at(text, at) {
                Some(quote)
                    if let Some(around) =
                        around.filter(|around| around.quote.is_closed_by(quote)) =>
                {
                    return at + quote.backslashes - around.quote.backslashes;
                }
                Some(quote) if quote.backslashes > 0 && !open.starts_a_part(quote, around) => {
                    at += quote.len();
                }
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

fn seems_to_close_an_earlier_one(text: &str, inside: usize) -> bool {
    text[inside..]
        .chars()
        .next()
        .is_none_or(|next| next.is_whitespace() || ENDS_A_COMMAND.contains(&next))
}

fn end_of_quoted_part(text: &str, at: usize, quote: Quote, around: Option<Around>) -> usize {
    let inside = at + quote.len();
    let is_escaped = quote.backslashes > 0;
    let line_end = if is_escaped {
        end_of_line(text, inside)
    } else {
        text[inside..]
            .find('\n')
            .map_or(text.len(), |end| inside + end)
    };
    let is_unsure = seems_to_close_an_earlier_one(text, inside) || (is_escaped && around.is_none());
    quote
        .closes(&text[..line_end], inside)
        .filter(|end| around.is_none_or(|around| around.closes(&text[..*end], inside).is_none()))
        .map(|end| end..end + quote.len())
        .filter(|close| !is_unsure || !looks_like_an_opening(text, close))
        .map_or(inside, |close| close.end)
}

fn end_of_part_in_a_literal(text: &str, inside: usize) -> usize {
    next_quote_in_a_literal(&text[..end_of_line(text, inside)], inside)
        .filter(|close| {
            !seems_to_close_an_earlier_one(text, inside) || !looks_like_an_opening(text, close)
        })
        .map_or(inside, |close| close.end)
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

fn value_after_the_close(
    text: &str,
    start: usize,
    closed: Quote,
    open: &OpenQuote<'_>,
) -> Option<Range<usize>> {
    if open.has_a_literal_outside()
        && let Some(written) = quote_in_a_literal(&text[start..])
    {
        let around = open.outside();
        return Some(value_quoted_in_a_literal(
            text,
            start..start + written,
            around,
            Written::ToTheShell,
            open,
        ));
    }
    match Quote::at(text, start) {
        Some(next) if next.mark == b'`' => None,
        Some(next) if open.is_closed_outside_by(next) => {
            value_in_a_quote_that_seems_to_close(text, start + next.len(), next)
        }
        Some(next) => quoted_value(text, start, next, open.outside(), Written::ToTheShell, open),
        None if closes_what_is_around(text, start) => None,
        None => bare_value_after_the_close(text, start, closed, open),
    }
}

fn value_in_a_quote_that_seems_to_close(
    text: &str,
    from: usize,
    quote: Quote,
) -> Option<Range<usize>> {
    if is_before_a_words_end(text, from) {
        return None;
    }
    let end = quote
        .closes(&text[..end_of_line(text, from)], from)
        .filter(|end| !looks_like_an_opening(text, &(*end..*end + quote.len())))?;
    (!is_a_reference(&text[from..end])).then_some(from..end)
}

fn next_quote_in_a_literal(text: &str, from: usize) -> Option<Range<usize>> {
    text[from..].match_indices('\'').find_map(|(after, _)| {
        let at = from + after;
        quote_in_a_literal(&text[at..]).map(|written| at..at + written)
    })
}

fn bare_value_after_the_close(
    text: &str,
    start: usize,
    closed: Quote,
    open: &OpenQuote<'_>,
) -> Option<Range<usize>> {
    let outside = open.outside();
    let word_end = end_of_word(text, start, outside, open);
    if word_end == start || starts_from_elsewhere(text, start, word_end) {
        return None;
    }
    let line_end = end_of_line(text, start);
    let limit = outside
        .and_then(|around| around.closes(&text[..line_end], start))
        .unwrap_or(line_end);
    let own_close = if open.is_closed_outside_by(closed) {
        next_quote_in_a_literal(&text[..limit], start)
    } else {
        closed
            .closes(&text[..limit], start)
            .map(|end| end..end + closed.len())
    };
    let end = match own_close.filter(|close| !looks_like_an_opening(text, close)) {
        Some(close) if word_end == close.end => close.start,
        Some(close) => close.start.max(word_end),
        None => word_end,
    };
    Some(start..end)
}

fn quoted_value(
    text: &str,
    at: usize,
    quote: Quote,
    around: Option<Around>,
    written: Written,
    open: &OpenQuote<'_>,
) -> Option<Range<usize>> {
    let quote_around = around.map(|around| around.quote);
    if quote_around == Some(quote) && !is_closed_by_three(text, at, quote) {
        return value_after_the_close(text, at + quote.len(), quote, open);
    }
    let is_run_by_the_shell =
        written == Written::ToTheShell && quote.mark == b'`' && quote.backslashes == 0;
    if is_run_by_the_shell {
        return None;
    }
    let Quoted { inside, after } = quoted_text(text, at, quote, around);
    let Some(after) = after else {
        return Some(inside);
    };
    let ends_a_written_line = quote.backslashes > 0 && WRITTEN_WHITE_SPACE.is_match(&text[after..]);
    if !ends_a_written_line
        && let Some(word_end) = end_of_a_word_that_goes_on(text, after, around, written, open)
    {
        return Some(at..word_end);
    }
    (is_literal(quote, around, written) || !is_a_reference(&text[inside.clone()])).then_some(inside)
}

fn end_of_a_word_that_goes_on(
    text: &str,
    after: usize,
    around: Option<Around>,
    written: Written,
    open: &OpenQuote<'_>,
) -> Option<usize> {
    if written == Written::AsData || ends_after_its_own_quote(&text[after..]) {
        return None;
    }
    Some(end_of_word(text, after, around, open)).filter(|end| *end > after)
}

pub(crate) fn is_literal(quote: Quote, around: Option<Around>, written: Written) -> bool {
    quote.backslashes == 0
        && match quote.mark {
            b'\'' => around.is_none(),
            _ => written == Written::AsData,
        }
}

pub(crate) struct Quoted {
    pub inside: Range<usize>,
    after: Option<usize>,
}

fn are_three(text: &str, at: usize, quote: Quote) -> bool {
    quote.mark != b'`'
        && (0..3).all(|nth| {
            let at = at + nth * quote.len();
            at < text.len() && Quote::at(text, at) == Some(quote)
        })
}

fn closing_three(text: &str, from: usize, quote: Quote) -> Option<usize> {
    let mut from = from;
    loop {
        let end = quote.closes(text, from)?;
        if are_three(text, end, quote) {
            return Some(end);
        }
        from = end + quote.len();
    }
}

fn is_closed_by_three(text: &str, at: usize, quote: Quote) -> bool {
    are_three(text, at, quote) && closing_three(text, at + 3 * quote.len(), quote).is_some()
}

pub(crate) fn quoted_text(text: &str, at: usize, quote: Quote, around: Option<Around>) -> Quoted {
    let is_in_three = are_three(text, at, quote);
    let len = if is_in_three { 3 } else { 1 } * quote.len();
    let from = at + len;
    let close = if is_in_three {
        closing_three(text, from, quote)
    } else {
        quote.closes(text, from)
    };
    let limit = around
        .filter(|around| around.quote != quote)
        .and_then(|around| around.closes(text, from));
    match close {
        Some(end) if limit.is_none_or(|limit| end < limit) => Quoted {
            inside: from..end,
            after: Some(end + len),
        },
        _ => {
            let line_end = end_of_line(text, from);
            Quoted {
                inside: from..limit.map_or(line_end, |limit| limit.min(line_end)),
                after: None,
            }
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

fn value_quoted_in_a_literal(
    text: &str,
    opening: Range<usize>,
    around: Option<Around>,
    written: Written,
    open: &OpenQuote<'_>,
) -> Range<usize> {
    let inside = quoted_inside_a_literal(text, opening.end);
    let word_end = quote_in_a_literal(&text[inside.end..])
        .filter(|_| open.is_in_a_literal_command(around))
        .and_then(|len| end_of_a_word_that_goes_on(text, inside.end + len, around, written, open));
    word_end.map_or(inside, |end| opening.start..end)
}

pub(crate) fn is_written_literally(text: &str, around: Option<Around>) -> bool {
    around.is_some_and(|around| {
        around.quote.is_literal_in_the_shell() && !holds_a_shell_command(around.text_before(text))
    })
}

fn starts_from_elsewhere(text: &str, at: usize, word_end: usize) -> bool {
    text[at..].starts_with("$(")
        || text[at..].starts_with("${{")
        || is_a_reference(&text[at..word_end])
}

fn bare_value(
    text: &str,
    at: usize,
    around: Option<Around>,
    has_a_sign: bool,
    open: &OpenQuote<'_>,
) -> Option<Range<usize>> {
    let word_end = end_of_word(text, at, around, open);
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
        starts_from_elsewhere(text, at, word_end)
    };
    (end > at && (is_written_literally(text, around) || !is_from_elsewhere)).then_some(at..end)
}

fn value_from_a_literal(
    text: &str,
    at: usize,
    around: Option<Around>,
    has_a_sign: bool,
    written: Written,
    open: &OpenQuote<'_>,
) -> Option<Range<usize>> {
    let from = at + quote_in_a_literal(&text[at..])?;
    match around {
        Some(around) if around.is_inside_a_literal => {
            value_after_the_close(text, from, around.quote, open)
        }
        Some(_) if has_a_sign && is_written_literally(text, around) => {
            bare_value(text, at, around, has_a_sign, open)
        }
        _ => Some(value_quoted_in_a_literal(
            text,
            at..from,
            around,
            written,
            open,
        )),
    }
}

pub(crate) fn closes_a_backtick_before_the_name(text: &str, named_at: usize, at: usize) -> bool {
    let is_right_after_the_sign = text[..at].ends_with([':', '=', '>']);
    let is_a_backtick = Quote::at(text, at).is_some_and(|quote| quote.mark == b'`');
    if !is_right_after_the_sign || !is_a_backtick {
        return false;
    }
    let line_start = LINE_END
        .find_iter(&text[..named_at])
        .last()
        .map_or(0, |end| end.end());
    let is_open_before_the_name = text[line_start..named_at].matches('`').count() % 2 == 1;
    is_open_before_the_name && !text[named_at..at].contains('`')
}

pub(crate) struct Named {
    pub name: Range<usize>,
    pub value: Range<usize>,
}

pub(crate) fn secrets_in(text: &str) -> impl Iterator<Item = Range<usize>> {
    named_in(text).into_iter().map(|named| named.value)
}

pub(crate) fn named_in(text: &str) -> Vec<Named> {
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
                _ => value_after_a_flag_in_a_list(&found, text).unwrap_or(named_to),
            };
            if closes_a_backtick_before_the_name(text, found.get(1)?.start(), at) {
                return None;
            }
            let around = open.around(at);
            let has_a_sign = sign.is_some();
            let json_literal = found
                .get(2)
                .and_then(|_| JSON_LITERAL.captures(&text[at..])?.get(1));
            let secret = match (Quote::at(text, at), json_literal) {
                _ if quote_in_a_literal(&text[at..]).is_some() => {
                    value_from_a_literal(text, at, around, has_a_sign, written, &open)
                }
                (_, Some(literal)) => Some(at..at + literal.len()),
                (Some(own), None) => quoted_value(text, at, own, around, written, &open),
                (None, None) => bare_value(text, at, around, has_a_sign, &open),
            }
            .filter(|range| !text[range.clone()].trim().is_empty())?;
            hidden_to = secret.end;
            Some(Named {
                name: found.get(1)?.range(),
                value: secret,
            })
        })
        .collect()
}
