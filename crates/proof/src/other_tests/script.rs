use super::Language;
use super::words::{Word, after_group, joined, text, words};
use crate::tests_seen::{INSIDE_A_GROUP, ReadTest};

const TESTS: [&str; 8] = [
    "it", "test", "specify", "xit", "xtest", "xspecify", "fit", "ftest",
];
const GROUPS: [&str; 6] = [
    "describe",
    "context",
    "suite",
    "xdescribe",
    "xcontext",
    "fdescribe",
];
const SWITCHED_OFF: [&str; 5] = ["xit", "xtest", "xspecify", "xdescribe", "xcontext"];
const SWITCHES_OFF: [&str; 7] = [
    "skip", "skipIf", "runIf", "todo", "fixme", "failing", "fails",
];
const SAYS_HOW_IT_RUNS: [&str; 9] = [
    "only",
    "each",
    "for",
    "concurrent",
    "sequential",
    "serial",
    "parallel",
    "shuffle",
    "describe",
];
const SKIPS_FROM_INSIDE: [&str; 6] = ["test", "it", "this", "t", "ctx", "context"];

struct Group<'a> {
    title: &'a str,
    end: usize,
    mark: Option<String>,
}

struct Called {
    opening: usize,
    is_a_group: bool,
    mark: Option<String>,
}

pub fn tests_in(source: &str) -> Vec<ReadTest> {
    let words = words(source, Language::Script);
    let mut found = Vec::new();
    let mut inside: Vec<Group<'_>> = Vec::new();
    let mut at = 0;
    while at < words.len() {
        inside.retain(|group| at < group.end);
        let Some((called, title)) = called_at(&words, at).and_then(|called| {
            let title = words
                .get(called.opening + 1)
                .filter(|word| word.is_quoted())?;
            Some((called, title))
        }) else {
            at += 1;
            continue;
        };
        let end = after_group(&words, called.opening);
        let of_a_group = inside.iter().find_map(|group| group.mark.clone());
        if called.is_a_group {
            inside.push(Group {
                title: title.unquoted(),
                end,
                mark: called.mark,
            });
            at = called.opening + 2;
            continue;
        }
        let after_the_title = &words[called.opening + 2..end.max(called.opening + 2)];
        found.push(ReadTest {
            name: inside
                .iter()
                .map(|group| group.title)
                .chain([title.unquoted()])
                .collect::<Vec<_>>()
                .join(INSIDE_A_GROUP),
            switched_off_by: called
                .mark
                .or(of_a_group)
                .or_else(|| skipped_from_inside(after_the_title)),
            code: joined(&words[called.opening..end]),
            body: (!is_empty(after_the_title)).then(|| joined(after_the_title)),
        });
        at = end;
    }
    found
}

fn called_at(words: &[Word<'_>], at: usize) -> Option<Called> {
    let first = text(words, at);
    let is_a_test = TESTS.contains(&first);
    if !is_a_test && !GROUPS.contains(&first) {
        return None;
    }
    if at > 0 && text(words, at - 1) == "." && (at < 2 || text(words, at - 2) != "Deno") {
        return None;
    }
    let mut called = Called {
        opening: at + 1,
        is_a_group: !is_a_test,
        mark: SWITCHED_OFF.contains(&first).then(|| first.to_owned()),
    };
    let mut path = first.to_owned();
    while text(words, called.opening) == "." {
        let how = text(words, called.opening + 1);
        path = format!("{path}.{how}");
        if SWITCHES_OFF.contains(&how) {
            called.mark.get_or_insert_with(|| path.clone());
        } else if !SAYS_HOW_IT_RUNS.contains(&how) {
            return None;
        }
        called.is_a_group |= how == "describe";
        called.opening += 2;
    }
    if words.get(called.opening).is_some_and(Word::is_quoted) {
        called.opening += 1;
    } else if text(words, called.opening) == "(" {
        let after = after_group(words, called.opening);
        if text(words, after) == "(" {
            called.opening = after;
        }
    }
    (text(words, called.opening) == "(").then_some(called)
}

fn skipped_from_inside(words: &[Word<'_>]) -> Option<String> {
    words.windows(4).find_map(|four| {
        let [on, dot, does, opening] = four else {
            return None;
        };
        let skips = SKIPS_FROM_INSIDE.contains(&on.text)
            && dot.text == "."
            && ["skip", "fixme"].contains(&does.text)
            && opening.text == "(";
        skips.then(|| format!("{}.{}", on.text, does.text))
    })
}

fn is_empty(after_the_title: &[Word<'_>]) -> bool {
    let block = after_the_title.windows(3).position(|three| {
        [">", ")"].contains(&three[0].text) && three[1].text == "{" && three[2].text == "}"
    });
    let has_a_block_that_says_something = after_the_title.windows(3).any(|three| {
        [">", ")"].contains(&three[0].text) && three[1].text == "{" && three[2].text != "}"
    });
    after_the_title.len() <= 1 || block.is_some() && !has_a_block_that_says_something
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_are_named_by_their_groups_and_take_the_marks_around_them() {
        let source = "import { test } from 'x';\nfit.toString(); /a/.test('b');\ndescribe('a', () => {\n  beforeEach(() => {});\n  it.each([[1, 2]])('adds %d', (n) => { go(n); });\n  xit(`b ${c}`, async function () { go(); });\n  test.describe.skip('d', () => { test('e', async ({ page }) => { go(); }); });\n});\ntest('f', async () => { test.skip(slow, 'x'); go(); });\nit.skipIf(slow)('g', () => { go(); });\ntest.step('no', () => {});\ntest.each`a | b\n1 | 2`('h', () => { go(); });\nit.todo('i');\n";
        let read: Vec<(String, Option<String>, bool)> = tests_in(source)
            .into_iter()
            .map(|test| (test.name, test.switched_off_by, test.body.is_none()))
            .collect();
        let wanted = [
            ("a > adds %d", None, false),
            ("a > b ${c}", Some("xit"), false),
            ("a > d > e", Some("test.describe.skip"), false),
            ("f", Some("test.skip"), false),
            ("g", Some("it.skipIf"), false),
            ("h", None, false),
            ("i", Some("it.todo"), true),
        ]
        .map(|(name, by, is_empty)| (name.to_owned(), by.map(str::to_owned), is_empty));
        assert_eq!(read, wanted);
    }
}
