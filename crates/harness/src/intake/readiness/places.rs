use super::general::quoted;
use super::markdown::{code, without_html_comments};
use super::phrases::PHRASES;
use super::{Answer, Quote, Reading};
use crate::intake::Assignment;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Names {
    Place,
    PerhapsSymbol,
    Nothing,
}

fn is_word(part: &str) -> bool {
    part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn without_line(code: &str) -> &str {
    let is_line = |c: char| c.is_ascii_digit() || matches!(c, 'L' | 'C' | '-');
    if let Some((path, line)) = code.split_once("#L")
        && line.starts_with(|c: char| c.is_ascii_digit())
        && line.chars().all(is_line)
    {
        return path;
    }
    let without = code.trim_end_matches(|c: char| c.is_ascii_digit() || c == ':' || c == '-');
    if code.contains(':') && !without.is_empty() {
        without
    } else {
        code
    }
}

fn is_generic(code: &str) -> bool {
    code.split_once('<').is_some_and(|(name, arguments)| {
        name.trim_end_matches("::").split("::").all(is_word)
            && arguments
                .strip_suffix('>')
                .is_some_and(|inner| inner.contains(|c: char| c.is_ascii_alphabetic() || c == '_'))
            && arguments
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_:<>,&'*()[]; ".contains(c))
    })
}

fn names(code: &str) -> Names {
    let code = without_line(code);
    let is_path = code.contains('/')
        && !code.contains("//")
        && code.contains(|c: char| c.is_ascii_alphabetic())
        && code
            .chars()
            .all(|c| c.is_alphanumeric() || "/._-*{},@~+[]".contains(c));
    let is_file = code.rsplit_once('.').is_some_and(|(stem, extension)| {
        is_word(extension)
            && stem
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '*'))
    });
    let is_within_a_place = code.split_once(':').is_some_and(|(place, within)| {
        !within.starts_with([':', '/']) && is_word(within) && names(place) == Names::Place
    });
    let called = code
        .split_once('(')
        .filter(|(_, arguments)| arguments.ends_with(')'))
        .map(|(name, _)| name);
    let is_method_call = called.is_some_and(|name| name.replace("::", ".").split('.').all(is_word));
    let name = called.unwrap_or(code);
    let name = name.strip_suffix('!').unwrap_or(name);
    let is_scoped = name.contains("::") && name.split("::").all(is_word);
    let is_cased = name.trim_matches('_').contains('_')
        || name
            .as_bytes()
            .windows(2)
            .any(|pair| pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase());
    let is_symbol = is_scoped
        || is_method_call
        || is_generic(code)
        || (is_word(name) && (name != code || is_cased));
    if is_path || is_file || is_within_a_place || is_symbol {
        Names::Place
    } else if is_word(name) {
        Names::PerhapsSymbol
    } else {
        Names::Nothing
    }
}

fn words(code: &str) -> impl Iterator<Item = &str> {
    code.split_whitespace()
        .flat_map(|word| {
            let is_link = word.contains("//");
            word.split(move |c: char| c == '=' && !is_link)
        })
        .map(|word| word.trim_matches(|c: char| ",;:()'\"&".contains(c)))
}

fn declares(code: &str) -> bool {
    let mut words = code.split_whitespace().peekable();
    while let Some(word) = words.next() {
        let is_named = words.peek().is_some_and(|name| {
            name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && !PHRASES.declares.contains(name)
        });
        if is_named && PHRASES.declares.contains(&word) {
            return true;
        }
        let modifier = word.split('(').next().unwrap_or(word);
        if !PHRASES.before_declares.contains(&modifier) {
            return false;
        }
    }
    false
}

fn names_within(span: &str) -> Names {
    let whole = names(span);
    if whole != Names::Nothing {
        return whole;
    }
    let is_type_like = |word: &str| {
        is_word(word)
            && word.starts_with(|c: char| c.is_ascii_uppercase())
            && word.contains(|c: char| c.is_ascii_lowercase())
    };
    if declares(span) || words(span).any(|word| names(word) == Names::Place) {
        Names::Place
    } else if words(span).any(is_type_like) {
        Names::PerhapsSymbol
    } else {
        Names::Nothing
    }
}

fn places_in_line(line: &str) -> Vec<&str> {
    let places: Vec<&str> = words(line)
        .filter(|word| names(word) == Names::Place)
        .collect();
    if places.is_empty() && declares(line) {
        vec![line]
    } else {
        places
    }
}

pub fn place(record: &Assignment) -> Reading {
    let code = code(&without_html_comments(&record.body));
    let inline = |wanted: Names| {
        code.inline
            .iter()
            .filter(move |span| names_within(span) == wanted)
            .map(|span| quoted(record, span))
    };
    let fenced = code
        .fenced
        .iter()
        .flat_map(|line| places_in_line(line))
        .map(|place| quoted(record, place));
    let places: Vec<Quote> = inline(Names::Place).chain(fenced).collect();
    if !places.is_empty() {
        return Reading {
            answer: Answer::Yes,
            evidence: places,
        };
    }
    let perhaps: Vec<Quote> = inline(Names::PerhapsSymbol).collect();
    Reading {
        answer: if perhaps.is_empty() {
            Answer::No
        } else {
            Answer::Unknown
        },
        evidence: perhaps,
    }
}
