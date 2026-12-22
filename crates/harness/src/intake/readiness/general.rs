use std::collections::BTreeMap;

use super::markdown::{code, paragraphs, sections, without_html_comments};
use super::references::{Repository, before_issue};
use super::{Answer, Question, Quote, Reading};
use crate::intake::Assignment;

pub const GENERAL: &[Question] = &[
    Question {
        key: "acceptance",
        asks: "Does the body have an acceptance section with an item someone can observe?",
        read: acceptance,
    },
    Question {
        key: "place",
        asks: "Does the body name where, as a path or symbol in code formatting?",
        read: place,
    },
    Question {
        key: "prerequisites",
        asks: "Is every prerequisite stated in the body or a comment also a native blocker?",
        read: prerequisites,
    },
    Question {
        key: "one-change",
        asks: "Is it one change?",
        read: one_change,
    },
];

struct Phrases {
    acceptance_titles: &'static [&'static str],
    prerequisite_titles: &'static [&'static str],
    prerequisite: &'static [&'static str],
    denied_before: &'static [&'static str],
    history_after: &'static [&'static str],
    tracking: &'static [&'static str],
}

const PHRASES: Phrases = Phrases {
    acceptance_titles: &[
        "done when",
        "acceptance",
        "acceptance criteria",
        "definition of done",
    ],
    prerequisite_titles: &["blocked by", "depends on", "prerequisites", "dependencies"],
    prerequisite: &[
        "blocked by",
        "blocked on",
        "depends on",
        "depend on",
        "waits for",
        "waits on",
        "requires",
        "after",
    ],
    denied_before: &["not", "no longer", "never", "isn't", "was", "were"],
    history_after: &["landed", "merged", "shipped", "closed", "was", "were"],
    tracking: &["tracking only"],
};

fn quoted(record: &Assignment, text: impl Into<String>) -> Quote {
    Quote {
        url: record.url.clone(),
        text: text.into(),
    }
}

fn acceptance(record: &Assignment) -> Reading {
    let body = without_html_comments(&record.body);
    let found = sections(&body, PHRASES.acceptance_titles);
    let items: Vec<Quote> = found
        .iter()
        .flat_map(|section| &section.items)
        .map(|item| quoted(record, *item))
        .collect();
    if items.is_empty() {
        Reading {
            answer: Answer::No,
            evidence: found
                .iter()
                .map(|section| quoted(record, section.title))
                .collect(),
        }
    } else {
        Reading {
            answer: Answer::Yes,
            evidence: items,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Names {
    Place,
    PerhapsSymbol,
    Nothing,
}

fn names(code: &str) -> Names {
    let is_word = |part: &str| {
        part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let without_line = code.trim_end_matches(|c: char| c.is_ascii_digit() || c == ':' || c == '-');
    let code = if code.contains(':') && !without_line.is_empty() {
        without_line
    } else {
        code
    };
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
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
    });
    let name = code
        .split_once('(')
        .filter(|(_, arguments)| arguments.ends_with(')'))
        .map_or(code, |(name, _)| name);
    let name = name.strip_suffix('!').unwrap_or(name);
    let is_scoped = name.contains("::") && name.split("::").all(is_word);
    let is_cased = name.trim_matches('_').contains('_')
        || name
            .as_bytes()
            .windows(2)
            .any(|pair| pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase());
    let is_symbol = is_scoped || (is_word(name) && (name != code || is_cased));
    if is_path || is_file || is_symbol {
        Names::Place
    } else if is_word(name) {
        Names::PerhapsSymbol
    } else {
        Names::Nothing
    }
}

fn place(record: &Assignment) -> Reading {
    let code = code(&without_html_comments(&record.body));
    let inline = |wanted: Names| {
        code.inline
            .iter()
            .filter(move |span| names(span) == wanted)
            .map(|span| quoted(record, span))
    };
    let around = |c: char| ",;:()'\"".contains(c);
    let fenced = code
        .fenced
        .iter()
        .flat_map(|line| line.split_whitespace())
        .map(|word| word.trim_matches(around))
        .filter(|word| names(word) == Names::Place)
        .map(|word| quoted(record, word));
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

fn ends_with_word(text: &str, words: &[&str]) -> bool {
    let text = text.trim_end();
    words.iter().any(|word| {
        text.strip_suffix(word)
            .is_some_and(|before| !before.ends_with(char::is_alphanumeric))
    })
}

fn starts_with_word(text: &str, words: &[&str]) -> bool {
    let text = text.trim_start();
    words.iter().any(|word| {
        text.strip_prefix(word)
            .is_some_and(|after| !after.starts_with(char::is_alphanumeric))
    })
}

fn stated_in(text: &str, repository: Repository<'_>) -> Vec<(String, String)> {
    let text = without_html_comments(text);
    let mut stated = Vec::new();
    for section in sections(&text, PHRASES.prerequisite_titles) {
        for item in section.items {
            let (issues, _) = repository.leading_issues(before_issue(item));
            let quote = format!("{} {item}", section.title);
            stated.extend(issues.into_iter().map(|issue| (issue, quote.clone())));
        }
    }
    for paragraph in paragraphs(&text) {
        let lowercase = paragraph.to_ascii_lowercase();
        for phrase in PHRASES.prerequisite {
            for (at, _) in lowercase.match_indices(phrase) {
                let before = &lowercase[..at];
                let after = &paragraph[at + phrase.len()..];
                let (issues, rest) = repository.leading_issues(before_issue(after));
                let end = paragraph.len() - rest.len();
                let is_part_of_a_word = before.ends_with(|c: char| c.is_alphanumeric() || c == '-');
                if is_part_of_a_word
                    || ends_with_word(before, PHRASES.denied_before)
                    || starts_with_word(&lowercase[end..], PHRASES.history_after)
                {
                    continue;
                }
                let quote = &paragraph[at..end];
                stated.extend(issues.into_iter().map(|issue| (issue, quote.to_owned())));
            }
        }
    }
    stated
}

fn prerequisites(record: &Assignment) -> Reading {
    let Some(repository) = Repository::of_issue(&record.url) else {
        return Reading {
            answer: Answer::Unknown,
            evidence: Vec::new(),
        };
    };
    let texts = std::iter::once((&record.url, &record.body)).chain(
        record
            .comments
            .iter()
            .map(|comment| (&comment.url, &comment.body)),
    );
    let mut stated: BTreeMap<String, Quote> = BTreeMap::new();
    for (url, text) in texts {
        for (issue, text) in stated_in(text, repository) {
            let url = url.clone();
            stated
                .entry(issue.to_ascii_lowercase())
                .or_insert(Quote { url, text });
        }
    }
    let is_native = |issue: &str| {
        record
            .blocked_by
            .nodes
            .iter()
            .any(|blocker| blocker.url.eq_ignore_ascii_case(issue))
    };
    let mut missing: Vec<Quote> = stated
        .iter()
        .filter(|(issue, _)| !is_native(issue))
        .map(|(_, quote)| quote.clone())
        .collect();
    missing.dedup();
    if missing.is_empty() {
        let mut evidence: Vec<Quote> = stated.into_values().collect();
        evidence.dedup();
        return Reading {
            answer: Answer::Yes,
            evidence,
        };
    }
    Reading {
        answer: if record.linked_issues_left_out > 0 {
            Answer::Unknown
        } else {
            Answer::No
        },
        evidence: missing,
    }
}

fn one_change(record: &Assignment) -> Reading {
    let open = record
        .sub_issues
        .nodes
        .iter()
        .filter(|issue| issue.state.eq_ignore_ascii_case("open"))
        .map(|issue| Quote {
            url: issue.url.clone(),
            text: issue.title.clone(),
        });
    let body = without_html_comments(&record.body);
    let tracking = std::iter::once(record.title.clone())
        .chain(paragraphs(&body))
        .filter(|text| {
            let lowercase = text.to_ascii_lowercase();
            PHRASES.tracking.iter().any(|phrase| {
                lowercase.match_indices(phrase).any(|(at, _)| {
                    let after = &lowercase[at + phrase.len()..];
                    !lowercase[..at].ends_with(char::is_alphanumeric)
                        && !after.starts_with(char::is_alphanumeric)
                })
            })
        })
        .map(|text| quoted(record, text));
    let evidence: Vec<Quote> = open.chain(tracking).collect();
    Reading {
        answer: if evidence.is_empty() {
            Answer::Unknown
        } else {
            Answer::No
        },
        evidence,
    }
}
