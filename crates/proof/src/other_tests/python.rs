use std::ops::Range;

use super::Language;
use super::words::{Word, joined, text, words};
use crate::tests_seen::{INSIDE_A_MODULE, ReadTest};

const BEGINS_A_TEST: &str = "test";
const MARKS: [&str; 6] = [
    "skip",
    "skipif",
    "xfail",
    "skipIf",
    "skipUnless",
    "expectedFailure",
];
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
    mark: Option<String>,
}

pub fn tests_in(source: &str) -> Vec<ReadTest> {
    let words = words(source, Language::Python);
    let statements = statements(&words);
    let mut found: Vec<ReadTest> = Vec::new();
    let mut inside: Vec<Class<'_>> = Vec::new();
    let mut mark: Option<String> = None;
    let mut of_the_file: Option<String> = None;
    let mut nth = 0;
    while let Some(statement) = statements.get(nth) {
        let here = &words[statement.words.clone()];
        nth += 1;
        inside.retain(|class| class.indent < statement.indent);
        let begins = usize::from(text(here, 0) == "async");
        match text(here, begins) {
            "@" => {
                mark = mark.or_else(|| mark_named(&here[1..]).map(|name| format!("@{name}")));
                continue;
            }
            "class" => inside.push(Class {
                indent: statement.indent,
                name: text(here, 1),
                mark: mark.take(),
            }),
            "def" => {
                let below = statements[nth..]
                    .iter()
                    .take_while(|below| below.indent > statement.indent)
                    .count();
                let body = &statements[nth..nth + below];
                nth += below;
                let own_mark = mark.take();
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
                    switched_off_by: own_mark
                        .or_else(|| inside.iter().find_map(|class| class.mark.clone()))
                        .or_else(|| skipped_from_inside(after_the_name)),
                    code: joined(all),
                    body: (!is_empty).then(|| joined(after_the_name)),
                });
            }
            MARKS_ALL_BELOW => {
                let named = (2..here.len())
                    .find_map(|at| mark_named(&here[at..]))
                    .map(|name| format!("{MARKS_ALL_BELOW} = {name}"));
                match inside.last_mut() {
                    Some(class) => class.mark = named,
                    None => of_the_file = named,
                }
            }
            _ => {}
        }
        mark = None;
    }
    for test in &mut found {
        if test.switched_off_by.is_none() {
            test.switched_off_by.clone_from(&of_the_file);
        }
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

fn mark_named(words: &[Word<'_>]) -> Option<String> {
    let path: Vec<&str> = words
        .iter()
        .take_while(|word| word.is_a_name() || word.text == ".")
        .map(|word| word.text)
        .collect();
    path.last()
        .is_some_and(|last| MARKS.contains(last))
        .then(|| path.concat())
}

fn skipped_from_inside(words: &[Word<'_>]) -> Option<String> {
    words.windows(3).find_map(|three| {
        SKIPS_FROM_INSIDE
            .iter()
            .find(|skips| three.iter().map(|word| word.text).eq(skips.iter().copied()))
            .map(|skips| skips.concat())
    })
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
        let source = "import pytest\n\nclass TestCart(\n    Base,\n):\n    pytestmark = pytest.mark.skip\n    def helper(self):\n        def test_inner(): pass\n    async def test_adds(self):\n        go('''\nclass No:\n''')\n\n@unittest.skipIf(True, 'x')\nclass TestOld:\n    def test_b(self): go()\n\n@pytest.mark.parametrize('a', [\n    1,\n])\n@patch('b')\ndef test_top(a):\n    if a:\n        pytest.skip('x')\n\ndef test_runs():\n    go() # pytest.skip('x')\n";
        let read: Vec<(String, Option<String>)> = tests_in(source)
            .into_iter()
            .map(|test| (test.name, test.switched_off_by))
            .collect();
        let wanted = [
            ("TestCart::test_adds", Some("pytestmark = pytest.mark.skip")),
            ("TestOld::test_b", Some("@unittest.skipIf")),
            ("test_top", Some("pytest.skip")),
            ("test_runs", None),
        ]
        .map(|(name, by)| (name.to_owned(), by.map(str::to_owned)));
        assert_eq!(read, wanted);
    }

    #[test]
    fn a_mark_for_the_whole_file_is_on_each_of_its_tests() {
        let source = "pytestmark = [pytest.mark.slow, pytest.mark.xfail(strict=True)]\ndef test_a():\n    go()\n";
        let read = tests_in(source);
        assert_eq!(
            read[0].switched_off_by.as_deref(),
            Some("pytestmark = pytest.mark.xfail")
        );
    }
}
