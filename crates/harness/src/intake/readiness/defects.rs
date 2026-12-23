use super::general::quoted;
use super::markdown::{
    Section, item, on_one_line, outside_sections, paragraphs, phrase_starts, sections,
    with_code_masked, with_labels_on_their_own_line, without_html_comments,
};
use super::phrases::{PHRASES, says_any};
use super::prerequisites::{SENTENCE_MARKS, sentence_at};
use super::{Answer, AskedOf, Question, Reading};
use crate::intake::Assignment;

pub const fn of_defects(label: &'static str) -> [Question; 2] {
    [
        Question {
            key: "defect-parts",
            asks: "Does the body say what was observed, how to reproduce it and what was expected, each under its own heading?",
            ready: Answer::Yes,
            asked_of: AskedOf::IssuesLabelled(label),
            read: parts,
        },
        Question {
            key: "cause-apart",
            asks: "Is a stated cause kept apart, under a heading of its own after what was observed?",
            ready: Answer::Yes,
            asked_of: AskedOf::IssuesLabelled(label),
            read: cause_apart,
        },
    ]
}

fn parts_and_causes() -> Vec<&'static str> {
    [
        PHRASES.observed_titles,
        PHRASES.reproduce_titles,
        PHRASES.expected_titles,
        PHRASES.cause_titles,
    ]
    .concat()
}

fn body_of(record: &Assignment) -> String {
    with_labels_on_their_own_line(&without_html_comments(&record.body), &parts_and_causes())
}

fn parts(record: &Assignment) -> Reading {
    let body = body_of(record);
    let parts = [
        PHRASES.observed_titles,
        PHRASES.reproduce_titles,
        PHRASES.expected_titles,
    ]
    .map(|titles| sections(&body, titles));
    let all_present = parts
        .iter()
        .all(|found| found.iter().any(|section| !section.is_blank()));
    Reading {
        answer: if all_present { Answer::Yes } else { Answer::No },
        evidence: parts
            .iter()
            .flatten()
            .filter(|section| section.is_blank() != all_present)
            .map(|section| quoted(record, section.title))
            .collect(),
    }
}

fn cause_apart(record: &Assignment) -> Reading {
    let body = body_of(record);
    let says_something = |section: &Section<'_>| !section.is_blank();
    let mut causes = sections(&body, PHRASES.cause_titles);
    causes.retain(says_something);
    let too_early = causes_before_the_observation(&body);
    let stated: Vec<String> = causes
        .iter()
        .flat_map(|cause| paragraphs(&cause.text))
        .flat_map(|paragraph| statements(&paragraph))
        .collect();
    let elsewhere: Vec<String> = std::iter::once(record.title.clone())
        .chain(
            paragraphs(&outside_sections(&body, PHRASES.cause_titles))
                .iter()
                .map(|text| on_one_line(text)),
        )
        .collect();
    let says_it_again = |text: &&String| {
        let text = compared(text);
        stated
            .iter()
            .any(|cause| !phrase_starts(&text, cause).is_empty())
    };
    let mixed: Vec<String> = too_early
        .into_iter()
        .chain(elsewhere.iter().filter(says_it_again).cloned())
        .collect();
    let may_state_one: Vec<String> = elsewhere
        .iter()
        .filter(|text| says_any(text, PHRASES.may_state_a_cause))
        .cloned()
        .collect();
    let (answer, evidence) = if !mixed.is_empty() {
        (Answer::No, mixed)
    } else if !may_state_one.is_empty() {
        (Answer::Unknown, may_state_one)
    } else if causes.is_empty() {
        (Answer::Unknown, Vec::new())
    } else {
        let headings = causes.iter().map(|cause| cause.title.to_owned());
        (Answer::Yes, headings.collect())
    };
    Reading {
        answer,
        evidence: evidence
            .into_iter()
            .map(|text| quoted(record, text))
            .collect(),
    }
}

fn causes_before_the_observation(body: &str) -> Vec<String> {
    let titled = |titles: &[&str]| -> Vec<&str> {
        let found = sections(body, titles);
        found.iter().map(|section| section.title).collect()
    };
    let observed = titled(PHRASES.observed_titles);
    let causes = titled(PHRASES.cause_titles);
    let mut in_order = sections(body, &parts_and_causes());
    in_order.retain(|section| !section.is_blank());
    let first_observed = in_order
        .iter()
        .position(|section| observed.contains(&section.title));
    let only_the_leading_one = 1;
    in_order
        .iter()
        .take(first_observed.unwrap_or(only_the_leading_one))
        .filter(|section| causes.contains(&section.title))
        .map(|section| section.title.to_owned())
        .collect()
}

fn statements(paragraph: &str) -> Vec<String> {
    let text = without_emphasis(item(paragraph).unwrap_or(paragraph));
    let prose = with_code_masked(&text);
    let mut statements = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let sentence = sentence_at(&prose, at);
        at = sentence.end;
        statements.push(compared(&text[sentence]));
    }
    let is_one_sentence = statements.len() == 1;
    statements.retain(|statement| {
        let is_one_word = !statement.contains(' ');
        !statement.is_empty() && (is_one_sentence || !is_one_word)
    });
    statements
}

fn without_emphasis(text: &str) -> String {
    text.replace('*', "")
}

fn compared(text: &str) -> String {
    without_emphasis(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(SENTENCE_MARKS)
        .to_lowercase()
}
