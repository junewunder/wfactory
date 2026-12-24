use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::assignment::{
    Written, closes_a_backtick_before_the_name, is_a_placeholder, is_a_reference, is_literal,
    is_written_literally, quoted_text,
};
use crate::quotes::{Around, OpenQuote, Quote};
use crate::shape::pattern;

const HEADER: &str = "authorization";
const SCHEMES_OF_ONE_WORD: [&str; 5] = ["bearer", "basic", "token", "apikey", "negotiate"];
const SCHEMES_OF_A_LIST: [&str; 3] = ["digest", "aws4-hmac-sha256", "hmac"];

static NAMED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?xi)
        (?P<opens_a_call>\([\ \t]*)? \\*["'`] [\w-]*authorization \\*["'`] [\ \t]*,[\ \t]*
            (?:\[[\ \t]*)? (?:[&\w.:!]+\()* [bfru]{0,2} (?P<quoted_value>\\*["'`])
        | authorization (?:\\*["'`])? \]? [\ \t]* (?:=>|[:=]) [\ \t]* (?:\[[\ \t]*)?
        "#,
    )
});
static SCHEME: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*([A-Za-z][A-Za-z0-9-]*)[ \t]+"));
static ONE_WORD: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\S+"));
static LINE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(?:[^\n\r\\]|\\[^nr])*"));
static BARE_BEARER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)\bbearer[ \t]+([A-Za-z0-9_.~+/=-]{16,})"));

pub(crate) fn is_the_header(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(HEADER)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Counts {
    Always,
    OnlyAfterAScheme,
}

struct AfterScheme {
    from: usize,
    is_known: bool,
    is_one_word: bool,
}

fn after_scheme(value: &str) -> AfterScheme {
    let named = SCHEME.captures(value).and_then(|found| {
        let scheme = found[1].to_ascii_lowercase();
        let is_one_word = SCHEMES_OF_ONE_WORD.contains(&scheme.as_str());
        (is_one_word || SCHEMES_OF_A_LIST.contains(&scheme.as_str())).then(|| AfterScheme {
            from: found[0].len(),
            is_known: true,
            is_one_word,
        })
    });
    named.unwrap_or(AfterScheme {
        from: 0,
        is_known: false,
        is_one_word: false,
    })
}

pub(crate) fn secret_in_whole_value(value: &str) -> Option<Range<usize>> {
    let from = after_scheme(value).from;
    (!is_a_placeholder(&value[from..])).then_some(from..value.len())
}

fn secret_from(
    text: &str,
    at: usize,
    around: Option<Around>,
    counts: Counts,
    written: Written,
) -> Option<Range<usize>> {
    let own =
        Quote::at(text, at).filter(|quote| around.is_none_or(|around| around.quote != *quote));
    let value = match own {
        Some(quote) => quoted_text(text, at, quote, around).inside,
        None => {
            let end = around.and_then(|around| around.closes(text, at));
            let inside = &text[at..end.unwrap_or(text.len())];
            at..at + LINE.find(inside)?.len()
        }
    };
    let scheme = after_scheme(&text[value.clone()]);
    if counts == Counts::OnlyAfterAScheme && !scheme.is_known {
        return None;
    }
    let from = value.start + scheme.from;
    let rest = &text[from..value.end];
    let secret = if own.is_none() && scheme.is_one_word {
        ONE_WORD.find(rest)?.as_str()
    } else {
        rest
    };
    let is_literal = own.map_or_else(
        || is_written_literally(text, around),
        |quote| is_literal(quote, around, written),
    );
    let is_from_elsewhere = if is_literal {
        is_a_placeholder
    } else {
        is_a_reference
    };
    (!is_from_elsewhere(rest) && !is_from_elsewhere(secret)).then(|| from..from + secret.len())
}

pub(crate) fn secrets_in(text: &str) -> Vec<Range<usize>> {
    let mut open = OpenQuote::new(text);
    let mut hidden_to = 0;
    let named = NAMED.captures_iter(text).filter_map(|named| {
        let (at, counts) = match (named.name("quoted_value"), named.name("opens_a_call")) {
            (Some(quote), None) => (quote.start(), Counts::OnlyAfterAScheme),
            (Some(quote), Some(_)) => (quote.start(), Counts::Always),
            (None, _) => (named.get(0)?.end(), Counts::Always),
        };
        if at < hidden_to || closes_a_backtick_before_the_name(text, named.get(0)?.start(), at) {
            return None;
        }
        let around = open.around(at);
        let is_set_in_the_shell = named[0].to_ascii_lowercase().ends_with("authorization=");
        let written = if is_set_in_the_shell {
            Written::ToTheShell
        } else {
            Written::AsData
        };
        let secret = secret_from(text, at, around, counts, written)?;
        hidden_to = secret.end;
        Some(secret)
    });
    let bare = BARE_BEARER
        .captures_iter(text)
        .filter_map(|found| found.get(1))
        .filter(|token| token.as_str().bytes().any(|byte| byte.is_ascii_digit()))
        .map(|token| token.range());
    named.chain(bare).collect()
}
