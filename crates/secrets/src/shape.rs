use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::assignment::{is_a_placeholder, is_a_reference};
use crate::quotes::OpenQuote;

pub(crate) fn pattern(text: &str) -> Regex {
    match Regex::new(text) {
        Ok(pattern) => pattern,
        Err(error) => unreachable!("a pattern written in this crate does not compile: {error}"),
    }
}

const DISTINCT_TOKENS: &str = r"(?x)
    gh[opusr]_[A-Za-z0-9_.-]{20,}
    | github_pat_[A-Za-z0-9_]{20,}
    | gl(?:pat|ptt|rt|dt|cbt|agent|oas|soat|ft|imt|ffct)-[A-Za-z0-9_.-]{16,}
    | xox[abceoprs]-[A-Za-z0-9-]{10,}
    | xapp-[0-9]-[A-Za-z0-9-]{10,}
    | [sr]k_(?:live|test)_[A-Za-z0-9]{10,}
    | whsec_[A-Za-z0-9+/=]{16,}
    | AIza[A-Za-z0-9_-]{35}
    | GOCSPX-[A-Za-z0-9_-]{20,}
    | ya29\.[A-Za-z0-9_-]{20,}
    | dckr_(?:pat|oat)_[A-Za-z0-9_-]{16,}
    | do[opr]_v1_[a-f0-9]{32,}
    | pypi-AgE[A-Za-z0-9_-]{16,}
    | tskey-[a-z]+-[A-Za-z0-9-]{10,}
    | lin_(?:api|oauth)_[A-Za-z0-9]{16,}
    | shp(?:at|ca|pa|ss)_[a-fA-F0-9]{32}
    | ATATT3x[A-Za-z0-9_=-]{20,}
    | AGE-SECRET-KEY-1[A-Z0-9]{40,}
    | eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}(?:\.[A-Za-z0-9_-]*)?
";

const TOKENS_AT_A_WORDS_START: &str = r"(?x)
    (?:^ | [^A-Za-z0-9\\] | \\+[nrt] | \\)
    (
        sk-[A-Za-z0-9_-]{20,}
        | (?:AKIA|ASIA)[A-Z0-9]{16}
        | npm_[A-Za-z0-9]{36}
        | hf_[A-Za-z0-9]{30,}
        | cio[A-Za-z0-9]{32}
        | gsk_[A-Za-z0-9]{20,}
        | xai-[A-Za-z0-9]{20,}
        | hv[bsr]\.[A-Za-z0-9_-]{20,}
        | SG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}
    )
";

const PRIVATE_KEY: &str = r"(?xs)
    -----BEGIN\ [A-Z0-9\ ]*PRIVATE\ KEY(?:\ BLOCK)?-----
    (?:
        .*?-----END\ [A-Z0-9\ ]*PRIVATE\ KEY(?:\ BLOCK)?-----
        | (?:(?:\s|\\+[nr])*[A-Za-z0-9+/=]{16,})+ (?:(?:\s|\\+[nr])+[A-Za-z0-9+/]*={1,2})?
    )
";

const PASSWORD_IN_A_URL: &str = r#"(?x)
    [A-Za-z][A-Za-z0-9+.-]*://[^\s/:@"'`<>\\]*:
    ([^\s/"'`<>\\]+)
    @([A-Za-z0-9.-]*)
"#;

const DIGEST_ALGORITHMS: [&str; 2] = ["sha256", "sha512"];

static DISTINCT: LazyLock<Regex> = LazyLock::new(|| pattern(DISTINCT_TOKENS));
static AT_A_WORDS_START: LazyLock<Regex> = LazyLock::new(|| pattern(TOKENS_AT_A_WORDS_START));
static KEY_BLOCK: LazyLock<Regex> = LazyLock::new(|| pattern(PRIVATE_KEY));
static IN_A_URL: LazyLock<Regex> = LazyLock::new(|| pattern(PASSWORD_IN_A_URL));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holds {
    MaybeACommand,
    Data,
}

pub(crate) fn passwords_in_urls(text: &str, holds: Holds) -> impl Iterator<Item = Range<usize>> {
    let mut open = OpenQuote::new(text);
    IN_A_URL.captures_iter(text).filter_map(move |found| {
        let password = found.get(1)?;
        let is_a_tag = DIGEST_ALGORITHMS.contains(&&found[2]);
        open.around(password.start());
        let is_from_elsewhere = if holds == Holds::Data || open.is_expanded_by_no_shell() {
            is_a_placeholder(password.as_str())
        } else {
            is_a_reference(password.as_str())
        };
        (!is_a_tag && !is_from_elsewhere).then(|| password.range())
    })
}

pub(crate) fn tokens_in(text: &str) -> impl Iterator<Item = Range<usize>> {
    let at_a_words_start = AT_A_WORDS_START
        .captures_iter(text)
        .filter_map(|found| found.get(1))
        .filter(|token| token.as_str().bytes().any(|byte| byte.is_ascii_digit()));
    DISTINCT
        .find_iter(text)
        .chain(at_a_words_start)
        .map(|found| found.range())
}

pub(crate) fn private_keys_in(text: &str) -> impl Iterator<Item = Range<usize>> {
    KEY_BLOCK.find_iter(text).map(|found| found.range())
}

pub(crate) fn secrets_in(text: &str, holds: Holds) -> Vec<Range<usize>> {
    tokens_in(text)
        .chain(private_keys_in(text))
        .chain(passwords_in_urls(text, holds))
        .collect()
}
