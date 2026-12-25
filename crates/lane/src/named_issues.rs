use std::ops::Range;
use std::sync::LazyLock;

use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use regex::RegexSet;

const GITHUB: &str = "github.com/";
const ISSUES: &str = "issues";
const ENDS_AN_ADDRESS: &str = "<>\"'`|)]";
const FIELDS_OF_A_LOG_LINE: usize = 2;
const SHORTEST_COMMIT: usize = 7;
const LONGEST_COMMIT: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedIssue {
    repo: Option<String>,
    pub number: u64,
}

impl NamedIssue {
    pub fn is_in(&self, repo: &str) -> bool {
        self.repo
            .as_deref()
            .is_none_or(|named| named.eq_ignore_ascii_case(repo))
    }
}

static PROGRAM_OUTPUT: LazyLock<Option<RegexSet>> = LazyLock::new(|| {
    RegexSet::new([
        r"\x1b\[",
        r"\S\t",
        r"^\[?\d{4}[-/]\d\d[-/]\d\d[T ]\d\d:\d\d",
        r"^\[?\d\d:\d\d:\d\d",
        r"^(?:[A-Z][a-z]{2} )?[A-Z][a-z]{2} [ \d]\d \d\d:\d\d:\d\d",
        r"^\[?(?:TRACE|DEBUG|INFO|WARN|WARNING|ERROR|FATAL|CRITICAL)\b",
        r"^\[(?i:trace|debug|info|notice|warn|warning|error|fatal|critical)\]",
        r"^(?i:trace|debug|info|notice|warn|warning|error|critical)(?:\[\w+\])?: ",
        r"^(?:Uncaught )?[\w.]+(?:Error|Exception)(?: \[\w+\])?: ",
        r"^Caused by:(?:$| [\w.$]+: )",
        r"^(?:fatal|remote|hint): ",
        r"^[$%] ",
        r"^[\w.-]+@[\w.-]+[: ]\S*[$#%] ",
        r"^[\w./-]+:\d+(?::\d+)?: ",
        r"^(?:thread '|Traceback \(|at \S+\(|diff --git |@@ |\+\+\+ |--- \S)",
        r#"^File ""#,
        r"^commit [0-9a-f]{7,40}\b",
        r"^Merge pull request #\d+ from ",
    ])
    .ok()
});

pub fn issues_named_in(prompt: &str) -> Vec<NamedIssue> {
    let typed = without_tagged_parts(prompt);
    let mut named = Vec::new();
    for part in written_by_hand(&typed) {
        match part {
            Part::Words(at) => named_in_words(&typed, at, &mut named),
            Part::Address(address) => named.extend(named_by_address(&address)),
            Part::Code(_) => {}
        }
    }
    let mut once: Vec<NamedIssue> = Vec::new();
    for issue in named {
        if !once.contains(&issue) {
            once.push(issue);
        }
    }
    once
}

pub fn typed_by_hand(prompt: &str) -> String {
    let typed = without_tagged_parts(prompt);
    let parts: Vec<String> = written_by_hand(&typed)
        .into_iter()
        .map(|part| match part {
            Part::Words(at) => typed[at].to_owned(),
            Part::Address(text) | Part::Code(text) => text,
        })
        .collect();
    parts.join("\n")
}

enum Part {
    Code(String),
    Words(Range<usize>),
    Address(String),
}

fn written_by_hand(text: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut pasted: Vec<Range<usize>> = Vec::new();
    let mut inside_other_words = 0usize;
    for (event, at) in Parser::new(text).into_offset_iter() {
        match event {
            Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::Item) => {
                pasted.extend(program_output_in(text, &at));
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                let is_pasted = pasted.iter().any(|pasted| pasted.contains(&at.start));
                if inside_other_words == 0 && !is_pasted {
                    parts.push(Part::Address(dest_url.into_string()));
                }
                inside_other_words += 1;
            }
            Event::Start(Tag::Image { .. } | Tag::CodeBlock(_) | Tag::BlockQuote(_)) => {
                inside_other_words += 1;
            }
            Event::End(
                TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock | TagEnd::BlockQuote(_),
            ) => {
                inside_other_words = inside_other_words.saturating_sub(1);
            }
            Event::Code(code) if inside_other_words == 0 => {
                if !pasted.iter().any(|pasted| pasted.contains(&at.start)) {
                    parts.push(Part::Code(code.into_string()));
                }
            }
            Event::Text(_) if inside_other_words == 0 => {
                if pasted.iter().any(|pasted| pasted.contains(&at.start)) {
                    continue;
                }
                match parts.last_mut() {
                    Some(Part::Words(before)) if before.end == at.start => before.end = at.end,
                    _ => parts.push(Part::Words(at)),
                }
            }
            _ => {}
        }
    }
    parts
}

fn program_output_in(text: &str, block: &Range<usize>) -> Option<Range<usize>> {
    let mut start = block.start;
    for line in text[block.clone()].split_inclusive('\n') {
        if is_program_output(line) {
            return Some(start..block.end);
        }
        start += line.len();
    }
    None
}

fn is_program_output(line: &str) -> bool {
    let line = line.trim();
    let said = line.trim_start_matches(['*', '-', '+', '|', '\\', '/', ' ']);
    let is_known = PROGRAM_OUTPUT
        .as_ref()
        .is_some_and(|known| known.is_match(line) || known.is_match(said));
    is_known || starts_with_a_commit(said) || has_the_fields_of_a_log_line(said)
}

fn starts_with_a_commit(line: &str) -> bool {
    let Some((word, _)) = line.split_once(' ') else {
        return false;
    };
    (SHORTEST_COMMIT..=LONGEST_COMMIT).contains(&word.len())
        && word
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && word.bytes().any(|byte| byte.is_ascii_digit())
        && word.bytes().any(|byte| byte.is_ascii_alphabetic())
}

fn has_the_fields_of_a_log_line(line: &str) -> bool {
    let fields = line.split_whitespace().filter(|word| {
        word.split_once('=').is_some_and(|(name, value)| {
            !value.is_empty()
                && name.starts_with(|c: char| c.is_ascii_alphabetic())
                && name.chars().all(is_in_a_name)
        })
    });
    fields.count() >= FIELDS_OF_A_LOG_LINE
}

fn is_in_a_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
}

fn without_tagged_parts(text: &str) -> String {
    let mut kept = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        let (before, tagged) = rest.split_at(open);
        kept.push_str(before);
        if let Some(length) = tagged_part_at_the_start(tagged) {
            kept.push(' ');
            rest = &tagged[length..];
        } else {
            kept.push('<');
            rest = &tagged[1..];
        }
    }
    kept.push_str(rest);
    kept
}

fn tagged_part_at_the_start(text: &str) -> Option<usize> {
    let inside = text.strip_prefix('<')?;
    let name = &inside[..inside.find(|c: char| !is_in_a_name(c))?];
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let after_name = &inside[name.len()..];
    if !after_name.starts_with(|c: char| c == '>' || c.is_whitespace()) {
        return None;
    }
    let closing = format!("</{name}>");
    let opened = 1 + name.len() + after_name.find('>')? + 1;
    Some(opened + text[opened..].find(&closing)? + closing.len())
}

fn named_in_words(text: &str, words: Range<usize>, named: &mut Vec<NamedIssue>) {
    let mut at = words.start;
    while let Some(c) = text[at..words.end].chars().next() {
        let rest = &text[at..words.end];
        let begins_a_word = !text[..at].chars().next_back().is_some_and(is_in_a_name);
        if begins_a_word && let Some(address) = address_at_the_start(rest) {
            named.extend(named_by_address(address));
            at += address.len();
            continue;
        }
        if c == '#' {
            named.extend(named_by_number(&text[..at], &rest[1..]));
        }
        at += c.len_utf8();
    }
}

fn address_at_the_start(text: &str) -> Option<&str> {
    let is_address = ["https://", "http://", "www.", GITHUB]
        .iter()
        .any(|start| starts_with_in_any_case(text, start));
    let end = text
        .find(|c: char| c.is_whitespace() || ENDS_AN_ADDRESS.contains(c))
        .unwrap_or(text.len());
    is_address.then(|| &text[..end])
}

fn starts_with_in_any_case(text: &str, start: &str) -> bool {
    text.get(..start.len())
        .is_some_and(|begins| begins.eq_ignore_ascii_case(start))
}

fn named_by_address(address: &str) -> Option<NamedIssue> {
    let mut path = address;
    for start in ["https://", "http://", "www."] {
        if starts_with_in_any_case(path, start) {
            path = &path[start.len()..];
        }
    }
    if !starts_with_in_any_case(path, GITHUB) {
        return None;
    }
    let mut parts = path[GITHUB.len()..].split(['/', '?', '#']);
    let (owner, name) = (parts.next()?, parts.next()?);
    if parts.next()? != ISSUES {
        return None;
    }
    let number = parts.next()?;
    Some(NamedIssue {
        repo: Some(format!("{owner}/{name}")),
        number: issue_number(number.trim_end_matches(|c: char| !c.is_alphanumeric()))?,
    })
}

fn named_by_number(before: &str, after: &str) -> Option<NamedIssue> {
    let digits = after
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(after.len());
    let (number, next) = after.split_at(digits);
    let mut next = next.chars();
    let runs_on = match next.next() {
        Some('-') => next.next().is_some_and(char::is_alphanumeric),
        Some(c) => c.is_alphanumeric() || c == '_',
        None => false,
    };
    if runs_on {
        return None;
    }
    let number = issue_number(number)?;
    let word_start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_in_a_name(*c) || *c == '/')
        .last()
        .map_or(before.len(), |(at, _)| at);
    let (earlier, word) = before.split_at(word_start);
    let after_another = earlier.ends_with('#')
        && word
            .strip_suffix('/')
            .is_some_and(|other| issue_number(other).is_some());
    if after_another || (word.is_empty() && !earlier.ends_with(['#', '&'])) {
        return Some(NamedIssue { repo: None, number });
    }
    let (owner, name) = word.split_once('/')?;
    let is_a_repo = !owner.is_empty()
        && !name.is_empty()
        && !name.contains('/')
        && !earlier.ends_with([':', '@', '#']);
    is_a_repo.then(|| NamedIssue {
        repo: Some(word.to_owned()),
        number,
    })
}

fn issue_number(digits: &str) -> Option<u64> {
    let all_digits = digits.bytes().all(|byte| byte.is_ascii_digit());
    all_digits
        .then(|| digits.parse().ok())
        .flatten()
        .filter(|number| *number > 0)
}

#[cfg(test)]
mod tests {
    use super::{PROGRAM_OUTPUT, issues_named_in, typed_by_hand};

    const REPO: &str = "acme/paper";

    fn named(prompt: &str) -> Vec<u64> {
        issues_named_in(prompt)
            .into_iter()
            .filter(|issue| issue.is_in(REPO))
            .map(|issue| issue.number)
            .collect()
    }

    #[test]
    fn a_number_a_person_wrote_names_an_issue_once_in_the_order_written() {
        for (prompt, numbers) in [
            ("#812", vec![812]),
            ("Look at #812, then (#7) and #812 again.", vec![812, 7]),
            ("Fix #812/#813 and #9's test", vec![812, 813, 9]),
            ("- work on #812\n- then **#7**", vec![812, 7]),
            ("## About #812\n\nIt fails.", vec![812]),
            ("acme/paper#812 and Acme/Paper#7", vec![812, 7]),
            ("Is #812 the same_as the_other one?", vec![812]),
            ("On 2026-01-02 someone filed #812", vec![812]),
            ("#812: retry=3 is too few", vec![812]),
            ("Error handling in #812 is wrong", vec![812]),
            ("The error is caused by #812", vec![812]),
            ("Caused by: #812", vec![812]),
            ("Info on #812, filed 2026/01/02", vec![812]),
        ] {
            assert_eq!(named(prompt), numbers, "{prompt:?}");
        }
    }

    #[test]
    fn a_link_to_an_issue_of_the_repository_names_it() {
        for prompt in [
            "https://github.com/acme/paper/issues/812",
            "See https://github.com/acme/paper/issues/812.",
            "See (https://github.com/Acme/paper/issues/812#issuecomment-5), please",
            "<https://github.com/acme/paper/issues/812>",
            "[the fold](https://github.com/acme/paper/issues/812?x=1)",
            "github.com/acme/paper/issues/812",
        ] {
            assert_eq!(named(prompt), [812], "{prompt:?}");
        }
    }

    #[test]
    fn a_number_of_another_repository_names_nothing_here() {
        for prompt in [
            "https://github.com/acme/pens/issues/812",
            "[#812](https://github.com/acme/pens/issues/812)",
            "[see #812 there][there]\n\n[there]: https://github.com/acme/pens/issues/812",
            "acme/pens#812",
            "pens#812",
            "https://example.com/acme/paper/issues/812",
            "https://example.com/page#812",
            "https://example.com/#812",
            "https://github.com/acme/paper/discussions/812",
        ] {
            assert_eq!(named(prompt), [0; 0], "{prompt:?}");
        }
    }

    #[test]
    fn a_number_in_code_a_quote_or_a_tagged_part_names_nothing() {
        for prompt in [
            "Why does this fail?\n\n```\nfold #812\n```\n",
            "Why does this fail?\n```sh\nfold #812",
            "Why does this fail?\n\n    fold #812\n",
            "Run `fold #812` again",
            "> fold #812\n\nIs that right?",
            "<pasted_content id=\"a1\">\nfold #812\n\nand #7\n</pasted_content>",
            "Read <log>#812</log>",
        ] {
            assert_eq!(named(prompt), [0; 0], "{prompt:?}");
        }
    }

    #[test]
    fn a_number_in_a_pasted_log_names_nothing_though_no_fence_is_around_it() {
        for log in [
            "2026-01-02T03:04:05Z INFO folded #812",
            "[03:04:05] folded #812",
            "Jan  2 03:04:05 desk fold[7]: folded #812",
            "INFO folded #812",
            "error: cannot fold #812",
            "error[E0425]: cannot fold #812",
            "Error: cannot fold #812",
            "Warning: cannot fold #812",
            "Error: the fold failed\n\nCaused by:\n    cannot fold #812",
            "Caused by: java.io.IOException: cannot fold #812",
            "TypeError: cannot fold #812",
            "2026/01/02 03:04:05 folded #812",
            "2026/01/02 03:04:05 [error] 7#7: cannot fold #812",
            "[error] cannot fold #812",
            "[INFO] folded #812",
            "info: folded #812",
            "warn: folded #812",
            "fatal: cannot fold #812",
            "$ fold #812",
            "me@desk:~/paper$ fold #812",
            "src/fold.rs:12:5: see #812",
            "a1b2c3d Fold the map (#812)",
            "* a1b2c3d Fold the map (#812)",
            "| * a1b2c3d Fold the map (#812)",
            "Merge pull request #812 from acme/fold",
            "level=info folded=yes issue #812",
            "812\tOPEN\tfold #812",
            "\u{1b}[31mfold #812\u{1b}[0m",
            "thread 'main' panicked at fold.rs:1: #812",
            "INFO folding\nfolded #812\n  again #7",
        ] {
            assert_eq!(named(log), [0; 0], "{log:?}");
            let told = format!("Look at #5. It says:\n{log}\n\nand then #6 fails");
            assert_eq!(named(&told), [5, 6], "{told:?}");
        }
    }

    #[test]
    fn what_only_looks_like_a_number_of_an_issue_names_nothing() {
        for prompt in [
            "",
            "#",
            "#0",
            "# 812",
            "812",
            "##812",
            "&#812;",
            "#812px",
            "#812_a",
            "#812-fold",
            "page#812",
            "a/b/c#812",
            "#99999999999999999999999",
        ] {
            assert_eq!(named(prompt), [0; 0], "{prompt:?}");
        }
    }

    #[test]
    fn text_of_any_letters_and_any_open_tags_is_read_to_its_end() {
        for prompt in [
            "é#812",
            "<é #812",
            "Vec<T> and #812 <b",
            "a < b, #812 > c",
            "<a é> #812",
        ] {
            let _ = named(prompt);
        }
        assert_eq!(named("Vec<T> é — #812 <b"), [812]);
    }

    #[test]
    fn code_in_a_line_and_the_address_of_a_link_are_typed_and_pasted_text_is_not() {
        let typed = typed_by_hand(
            "Read `one` and [two](t3-thread://host/three).\n\n> four\n\n```\nfive\n```\n\nINFO `six`\n\n<log>seven</log>",
        );
        for word in ["one", "t3-thread://host/three"] {
            assert!(typed.contains(word), "{typed}");
        }
        for word in ["four", "five", "six", "seven"] {
            assert!(!typed.contains(word), "{typed}");
        }
    }

    #[test]
    fn every_pattern_of_program_output_compiles() {
        assert!(PROGRAM_OUTPUT.is_some());
    }
}
