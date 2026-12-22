use super::markdown::{Section, paragraphs, prose_of, sections, without_html_comments};
use super::phrases::PHRASES;
use super::references::{Repository, before_issue};
use super::{Answer, Quote, Reading};
use crate::intake::Assignment;

const SENTENCE_ENDS: [&str; 4] = [". ", "! ", "? ", "; "];

#[derive(Debug)]
struct Stated {
    issues: Vec<String>,
    settled: bool,
    quote: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    Prerequisite,
    History,
    Unsettled,
}

fn ends_with_word(text: &str, words: &[&str]) -> bool {
    let text = text.trim_end().replace('’', "'");
    words.iter().any(|word| {
        text.strip_suffix(word)
            .is_some_and(|before| !before.ends_with(char::is_alphanumeric))
    })
}

fn plain_words(text: &str) -> impl Iterator<Item = String> {
    text.split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
        .map(|word| word.to_lowercase().replace('’', "'"))
}

fn clause_words(text: &str) -> Vec<String> {
    plain_words(text)
        .filter(|word| word.contains(char::is_alphabetic))
        .skip_while(|word| PHRASES.joins_a_clause.contains(&word.as_str()))
        .collect()
}

fn is_past_verb(word: &str) -> bool {
    let is_regular = word.len() > 3 && word.ends_with("ed") && !word.ends_with("eed");
    is_regular || PHRASES.irregular_past.contains(&word)
}

fn has_past_verb(text: &str) -> bool {
    plain_words(text).any(|word| is_past_verb(&word))
}

fn starts_with_past_verb(text: &str) -> bool {
    let text = text.trim_start_matches(['*', '_', ')']);
    text.starts_with(char::is_whitespace)
        && plain_words(text)
            .find(|word| !word.ends_with("ly") && !PHRASES.before_verb.contains(&word.as_str()))
            .is_some_and(|verb| is_past_verb(&verb))
}

fn tells_history(clause: &str) -> bool {
    let words = clause_words(clause);
    let is_in = |word: &String, phrases: &[&str]| phrases.contains(&word.as_str());
    words
        .first()
        .is_some_and(|word| is_in(word, PHRASES.starts_a_told_clause))
        && !words
            .iter()
            .any(|word| is_in(word, PHRASES.unsettles_history))
        && words
            .windows(2)
            .any(|pair| is_past_verb(&pair[1]) && !is_in(&pair[0], PHRASES.before_a_noun))
}

fn gives_order(text: &str) -> bool {
    text.split([',', ':', '(']).any(|clause| {
        let words = clause_words(clause);
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let is_told = match words.as_slice() {
            [order] => PHRASES.order.contains(order),
            [order, object, ..] => {
                PHRASES.order.contains(order) && PHRASES.object_of_order.contains(object)
            }
            [] => false,
        };
        let without_only: Vec<&str> = words.into_iter().filter(|word| *word != "only").collect();
        is_told
            || without_only.windows(2).any(|pair| {
                PHRASES.before_order.contains(&pair[0]) && PHRASES.order.contains(&pair[1])
            })
    })
}

fn told_by(before: &str, rest: &str) -> Told {
    let opens_the_sentence = clause_words(before).is_empty();
    let last_clause = before.rsplit(',').next().unwrap_or(before);
    let is_ordered = gives_order(before) || (opens_the_sentence && gives_order(rest));
    let is_past = starts_with_past_verb(rest)
        || tells_history(last_clause)
        || (opens_the_sentence && rest.split(',').any(tells_history));
    match (is_ordered, is_past) {
        (true, false) if !has_past_verb(before) => Told::Prerequisite,
        (false, true) => Told::History,
        _ => Told::Unsettled,
    }
}

fn sentence_start(text: &str) -> usize {
    SENTENCE_ENDS
        .iter()
        .filter_map(|end| text.rfind(end).map(|at| at + end.len()))
        .max()
        .unwrap_or(0)
}

fn until_sentence_end(text: &str) -> &str {
    let end = SENTENCE_ENDS
        .iter()
        .filter_map(|end| text.find(end))
        .min()
        .unwrap_or(text.len());
    &text[..end]
}

fn says_none(text: &str) -> bool {
    plain_words(text)
        .find(|word| !word.is_empty())
        .is_some_and(|word| PHRASES.no_prerequisite.contains(&word.as_str()))
}

fn read_references(
    issues: Vec<String>,
    settled: bool,
    rest: &str,
    quote: &str,
    repository: Repository<'_>,
) -> Vec<Stated> {
    let mut others = repository.issues_in(rest);
    others.retain(|issue| !issues.contains(issue));
    [(issues, settled), (others, false)]
        .into_iter()
        .filter(|(issues, _)| !issues.is_empty())
        .map(|(issues, settled)| Stated {
            issues,
            settled,
            quote: quote.to_owned(),
        })
        .collect()
}

fn read_loosely(text: &str, quote: &str, repository: Repository<'_>) -> Vec<Stated> {
    let Some((before, issues, rest)) = repository.first_issues(text) else {
        return Vec::from_iter((!says_none(text)).then(|| Stated {
            issues: Vec::new(),
            settled: false,
            quote: quote.to_owned(),
        }));
    };
    let is_doubted =
        plain_words(before).any(|word| PHRASES.doubts_a_reference.contains(&word.as_str()));
    let settled = !is_doubted && !has_past_verb(before) && !starts_with_past_verb(rest);
    read_references(issues, settled, rest, quote, repository)
}

fn read_item(item: &str, quote: &str, repository: Repository<'_>) -> Vec<Stated> {
    let prose = prose_of(item);
    let (issues, rest) = repository.leading_issues(before_issue(&prose));
    if issues.is_empty() {
        read_loosely(&prose, quote, repository)
    } else {
        read_references(issues, true, rest, quote, repository)
    }
}

fn stated_in_section(section: &Section<'_>, repository: Repository<'_>) -> Vec<Stated> {
    let quote = |line: &str| format!("{} {line}", section.title);
    let mut stated: Vec<Stated> = section
        .items
        .iter()
        .flat_map(|item| read_item(item, &quote(item), repository))
        .collect();
    let mut unresolved = Vec::new();
    for (index, paragraph) in section.paragraphs.iter().enumerate() {
        let comes_first = index == 0 && section.items.is_empty();
        for line in paragraph {
            let prose = prose_of(line);
            let (issues, rest) = repository.leading_issues(before_issue(&prose));
            if comes_first && issues.is_empty() {
                let (found, without): (Vec<Stated>, Vec<Stated>) =
                    read_loosely(&prose, &quote(line), repository)
                        .into_iter()
                        .partition(|stated| !stated.issues.is_empty());
                stated.extend(found);
                unresolved.extend(without);
                continue;
            }
            if issues.is_empty() || (!comes_first && starts_with_past_verb(rest)) {
                break;
            }
            stated.push(Stated {
                issues,
                settled: true,
                quote: quote(line),
            });
        }
    }
    if stated.is_empty() {
        stated.extend(unresolved.into_iter().next());
    }
    stated
}

fn is_prerequisite_title(paragraph: &str) -> bool {
    let words =
        paragraph.trim_matches(|c: char| c.is_whitespace() || matches!(c, '#' | '*' | '_' | ':'));
    PHRASES
        .prerequisite_titles
        .iter()
        .any(|title| words.eq_ignore_ascii_case(title))
}

fn stated_by_phrase(
    paragraph: &str,
    at: usize,
    phrase: &str,
    repository: Repository<'_>,
) -> Vec<Stated> {
    let from = at + phrase.len();
    let after = &paragraph[from..];
    let (issues, rest) = repository.leading_issues(before_issue(after));
    if !issues.is_empty() {
        return vec![Stated {
            issues,
            settled: true,
            quote: paragraph[at..paragraph.len() - rest.len()].to_owned(),
        }];
    }
    let held = until_sentence_end(after);
    let quote = paragraph[at..from + held.len()].trim_end_matches(['.', '!', '?', ';', ' ']);
    if held
        .chars()
        .all(|c| c.is_whitespace() || (c.is_ascii_punctuation() && c != '`'))
    {
        let opens_a_list = held.contains(':') && !is_prerequisite_title(paragraph);
        return Vec::from_iter(opens_a_list.then(|| Stated {
            issues: Vec::new(),
            settled: false,
            quote: quote.to_owned(),
        }));
    }
    let mut stated = read_loosely(held, quote, repository);
    let is_in_a_later_clause = repository
        .first_issues(held)
        .is_some_and(|(before, _, _)| before.contains(','));
    for stated in &mut stated {
        stated.settled &= !is_in_a_later_clause;
    }
    stated
}

fn stated_by_after(
    paragraph: &str,
    at: usize,
    phrase: &str,
    repository: Repository<'_>,
) -> Option<Stated> {
    let after = &paragraph[at + phrase.len()..];
    let (leading, rest) = repository.leading_issues(before_issue(after));
    let (issues, rest) = if leading.is_empty() {
        let held = until_sentence_end(after);
        let (between, issues, rest) = repository.first_issues(held)?;
        if between.contains(',') || has_past_verb(between) {
            return None;
        }
        (issues, &after[held.len() - rest.len()..])
    } else {
        (leading, rest)
    };
    let before = &paragraph[sentence_start(&paragraph[..at])..at];
    let told = told_by(before, until_sentence_end(rest));
    let quoted = &paragraph[at..paragraph.len() - rest.len()];
    let closes = quoted.contains('(') && !quoted.contains(')') && rest.starts_with(')');
    let end = paragraph.len() - rest.len() + usize::from(closes);
    (told != Told::History).then(|| Stated {
        issues,
        settled: told == Told::Prerequisite,
        quote: paragraph[at..end].to_owned(),
    })
}

fn stated_in(text: &str, repository: Repository<'_>) -> Vec<Stated> {
    let text = without_html_comments(text);
    let mut stated: Vec<Stated> = sections(&text, PHRASES.prerequisite_titles)
        .iter()
        .flat_map(|section| stated_in_section(section, repository))
        .collect();
    for paragraph in paragraphs(&text) {
        let lowercase = paragraph.to_ascii_lowercase();
        let places = |phrase: &'static str| {
            lowercase
                .match_indices(phrase)
                .map(|(at, _)| at)
                .filter(|at| {
                    let before = &lowercase[..*at];
                    let after = &lowercase[at + phrase.len()..];
                    !before.ends_with(|c: char| c.is_alphanumeric() || c == '-')
                        && !after.starts_with(|c: char| c.is_alphanumeric() || c == '-')
                        && !ends_with_word(before, PHRASES.denied_before)
                })
                .collect::<Vec<usize>>()
        };
        for phrase in PHRASES.prerequisite {
            for at in places(phrase) {
                stated.extend(stated_by_phrase(&paragraph, at, phrase, repository));
            }
        }
        for phrase in PHRASES.prerequisite_unless_past {
            for at in places(phrase) {
                stated.extend(stated_by_after(&paragraph, at, phrase, repository));
            }
        }
    }
    stated
}

pub fn prerequisites(record: &Assignment) -> Reading {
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
    let stated: Vec<(&String, Stated)> = texts
        .flat_map(|(url, text)| {
            stated_in(text, repository)
                .into_iter()
                .map(move |stated| (url, stated))
        })
        .collect();
    let is_native = |issue: &String| {
        record
            .blocked_by
            .nodes
            .iter()
            .any(|blocker| blocker.url.eq_ignore_ascii_case(issue))
    };
    let is_met = |stated: &Stated| !stated.issues.is_empty() && stated.issues.iter().all(is_native);
    let quotes = |wanted: &dyn Fn(&Stated) -> bool| {
        let mut read: Vec<String> = Vec::new();
        let mut quotes: Vec<Quote> = Vec::new();
        for (url, stated) in stated.iter().filter(|(_, stated)| wanted(stated)) {
            let issues = stated.issues.iter().map(|issue| issue.to_ascii_lowercase());
            let unread: Vec<String> = issues.filter(|issue| !read.contains(issue)).collect();
            let quote = Quote {
                url: (*url).clone(),
                text: stated.quote.clone(),
            };
            let adds = stated.issues.is_empty() || !unread.is_empty();
            if adds && !quotes.contains(&quote) {
                quotes.push(quote);
            }
            read.extend(unread);
        }
        quotes
    };
    let missing = quotes(&|stated| stated.settled && !is_met(stated));
    if !missing.is_empty() {
        return Reading {
            answer: if record.linked_issues_left_out > 0 {
                Answer::Unknown
            } else {
                Answer::No
            },
            evidence: missing,
        };
    }
    let unsettled = quotes(&|stated| !is_met(stated));
    if !unsettled.is_empty() {
        return Reading {
            answer: Answer::Unknown,
            evidence: unsettled,
        };
    }
    Reading {
        answer: if record.comments_left_out > 0 {
            Answer::Unknown
        } else {
            Answer::Yes
        },
        evidence: quotes(&|_| true),
    }
}
