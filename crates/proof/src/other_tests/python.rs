use std::ops::Range;

use super::Language;
use super::words::{Word, after_group, joined, place, text, words};
use crate::marks::{Mark, Stops};
use crate::tests_seen::{INSIDE_A_MODULE, ReadTest};

const BEGINS_A_TEST: &str = "test";
const SKIP: &str = "skip";
const SKIPS_IF: [&str; 2] = ["skipif", "skipIf"];
const SKIPS_UNLESS: &str = "skipUnless";
const XFAIL: &str = "xfail";
const EXPECTED_FAILURE: &str = "expectedFailure";
const SKIPS_FROM_INSIDE: [[&str; 3]; 4] = [
    ["pytest", ".", "skip"],
    ["pytest", ".", "xfail"],
    ["self", ".", "skipTest"],
    ["unittest", ".", "SkipTest"],
];
const MARKS_ALL_BELOW: &str = "pytestmark";

struct Statement {
    indent: usize,
    words: Range<usize>,
}

struct Class<'a> {
    indent: usize,
    name: &'a str,
    marks: Vec<Mark>,
}

pub fn tests_in(source: &str) -> Vec<ReadTest> {
    let words = words(source, Language::Python);
    let statements = statements(&words);
    let mut found: Vec<ReadTest> = Vec::new();
    let mut inside: Vec<Class<'_>> = Vec::new();
    let mut marks: Vec<Mark> = Vec::new();
    let mut of_the_file: Vec<Mark> = Vec::new();
    let mut nth = 0;
    while let Some(statement) = statements.get(nth) {
        let here = &words[statement.words.clone()];
        nth += 1;
        inside.retain(|class| class.indent < statement.indent);
        let begins = usize::from(text(here, 0) == "async");
        match text(here, begins) {
            "@" => {
                marks.extend(mark_named(&here[1..]).map(|mark| Mark {
                    name: format!("@{}", mark.name),
                    ..mark
                }));
                continue;
            }
            "class" => inside.push(Class {
                indent: statement.indent,
                name: text(here, 1),
                marks: std::mem::take(&mut marks),
            }),
            "def" => {
                let below = statements[nth..]
                    .iter()
                    .take_while(|below| below.indent > statement.indent)
                    .count();
                let body = &statements[nth..nth + below];
                nth += below;
                let own_marks = std::mem::take(&mut marks);
                let name = text(here, begins + 1);
                if !name.starts_with(BEGINS_A_TEST) {
                    continue;
                }
                let end = body
                    .last()
                    .map_or(statement.words.end, |last| last.words.end);
                let all = &words[statement.words.start..end];
                let after_the_name = &all[(begins + 2).min(all.len())..];
                let is_empty = body
                    .iter()
                    .all(|line| says_nothing(&words[line.words.clone()]))
                    && (!body.is_empty() || ends_with_nothing(here));
                found.push(ReadTest {
                    name: inside
                        .iter()
                        .map(|class| class.name)
                        .chain([name])
                        .collect::<Vec<_>>()
                        .join(INSIDE_A_MODULE),
                    marks: own_marks
                        .into_iter()
                        .chain(inside.iter().flat_map(|class| class.marks.iter().cloned()))
                        .chain(skips_on_the_same_line(here))
                        .chain(skips_from_inside(&words, body))
                        .collect(),
                    code: joined(all),
                    body: (!is_empty).then(|| joined(after_the_name)),
                });
            }
            MARKS_ALL_BELOW => {
                let below = match inside.last_mut() {
                    Some(class) => &mut class.marks,
                    None => &mut of_the_file,
                };
                below.extend(marks_listed(&here[1..]).into_iter().map(|mark| Mark {
                    name: format!("{MARKS_ALL_BELOW} = {}", mark.name),
                    ..mark
                }));
            }
            _ => {}
        }
        marks.clear();
    }
    for test in &mut found {
        test.marks.extend(of_the_file.iter().cloned());
    }
    found
}

fn statements(words: &[Word<'_>]) -> Vec<Statement> {
    let mut found: Vec<Statement> = Vec::new();
    let mut depth = 0usize;
    for (at, word) in words.iter().enumerate() {
        let goes_on = depth > 0 || at > 0 && words[at - 1].text == "\\";
        match found.last_mut() {
            Some(last) if goes_on || !word.begins_a_line => last.words.end = at + 1,
            _ => found.push(Statement {
                indent: word.column,
                words: at..at + 1,
            }),
        }
        match word.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    found
}

fn path_in(words: &[Word<'_>]) -> usize {
    words
        .iter()
        .take_while(|word| word.is_a_name() || word.text == ".")
        .count()
}

fn mark_named(words: &[Word<'_>]) -> Option<Mark> {
    let path = path_in(words);
    let name = text(words, path.checked_sub(1)?);
    let given = match text(words, path) {
        "(" => &words[path + 1..after_group(words, path)],
        _ => &[],
    };
    let is_given = |name: &str, value: &str| {
        given
            .windows(3)
            .any(|three| three.iter().map(|word| word.text).eq([name, "=", value]))
    };
    let first = |value: &str| {
        text(given, 0) == value && [",", ")"].contains(&text(given, 1))
            || is_given("condition", value)
    };
    let stops = match name {
        SKIP => Stops::Always,
        SKIPS_UNLESS => Stops::always_if(first("False")),
        _ if SKIPS_IF.contains(&name) => Stops::always_if(first("True")),
        XFAIL if is_given("run", "False") => Stops::Always,
        XFAIL => {
            let has_a_condition =
                text(given, 0) == "condition" || given.len() > 1 && text(given, 1) != "=";
            if has_a_condition && !first("True") {
                Stops::Sometimes
            } else {
                Stops::OnlyItsFailure
            }
        }
        EXPECTED_FAILURE => Stops::OnlyItsFailure,
        _ => return None,
    };
    let named: Vec<&str> = words[..path].iter().map(|word| word.text).collect();
    Some(Mark::new(named.concat(), stops, place(words, path - 1)))
}

fn marks_listed(words: &[Word<'_>]) -> Vec<Mark> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < words.len() {
        let path = path_in(&words[at..]);
        if path == 0 {
            at += 1;
            continue;
        }
        found.extend(mark_named(&words[at..]));
        at += path;
        if text(words, at) == "(" {
            at = after_group(words, at);
        }
    }
    found
}

fn skips_in(words: &[Word<'_>], is_always: impl Fn(usize) -> bool) -> Vec<Mark> {
    words
        .windows(3)
        .enumerate()
        .filter_map(|(at, three)| {
            let skips = SKIPS_FROM_INSIDE
                .iter()
                .find(|skips| three.iter().map(|word| word.text).eq(skips.iter().copied()))?;
            Some(Mark::new(
                skips.concat(),
                Stops::always_if(is_always(at)),
                place(three, 2),
            ))
        })
        .collect()
}

fn skips_on_the_same_line(signature: &[Word<'_>]) -> Vec<Mark> {
    skips_in(signature, |at| {
        at > 0 && [":", "raise", "return"].contains(&text(signature, at - 1))
    })
}

fn skips_from_inside(words: &[Word<'_>], body: &[Statement]) -> Vec<Mark> {
    let outermost = body.first().map(|first| first.indent);
    body.iter()
        .flat_map(|statement| {
            let line = &words[statement.words.clone()];
            skips_in(line, |at| {
                let is_first = at == 0 || at == 1 && ["raise", "return"].contains(&text(line, 0));
                is_first && Some(statement.indent) == outermost
            })
        })
        .collect()
}

fn says_nothing(statement: &[Word<'_>]) -> bool {
    match statement {
        [only] => only.text == "pass" || only.is_quoted(),
        dots => dots.iter().all(|word| word.text == "."),
    }
}

fn ends_with_nothing(line: &[Word<'_>]) -> bool {
    line.last()
        .is_some_and(|last| ["pass", "."].contains(&last.text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_are_named_by_their_classes_and_take_the_marks_above_them() {
        let source = "import pytest\n\nclass TestCart(\n    Base,\n):\n    pytestmark = pytest.mark.skip\n    def helper(self):\n        def test_inner(): pass\n    async def test_adds(self):\n        go('''\nclass No:\n''')\n\n@unittest.skipIf(True, 'x')\nclass TestOld:\n    def test_b(self): go()\n\n@unittest.skipIf(old, 'x')\n@pytest.mark.xfail\ndef test_two():\n    pytest.skip('x')\n\n@pytest.mark.parametrize('a', [\n    1,\n])\n@patch('b')\ndef test_top(a):\n    if a:\n        pytest.skip('x')\n\ndef test_runs():\n    go() # pytest.skip('x')\n";
        let read = tests_in(source);
        let read: Vec<_> = read
            .iter()
            .map(|test| (test.name.as_str(), test.marked()))
            .collect();
        let wanted = [
            (
                "TestCart::test_adds",
                vec![("pytestmark = pytest.mark.skip", Stops::Always)],
            ),
            ("TestOld::test_b", vec![("@unittest.skipIf", Stops::Always)]),
            (
                "test_two",
                vec![
                    ("@unittest.skipIf", Stops::Sometimes),
                    ("@pytest.mark.xfail", Stops::OnlyItsFailure),
                    ("pytest.skip", Stops::Always),
                ],
            ),
            ("test_top", vec![("pytest.skip", Stops::Sometimes)]),
            ("test_runs", vec![]),
        ];
        assert_eq!(read, wanted);
    }

    #[test]
    fn a_mark_for_the_whole_file_is_on_each_of_its_tests() {
        let source = "pytestmark = [pytest.mark.slow, pytest.mark.xfail(strict=True)]\ndef test_a():\n    go()\n";
        let read = tests_in(source);
        assert_eq!(
            read[0].marked(),
            [("pytestmark = pytest.mark.xfail", Stops::OnlyItsFailure)]
        );
    }
}
