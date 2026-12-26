use std::ops::Range;

use super::Language;
use super::words::{Word, after_group, joined, place, text, words};
use crate::marks::{Mark, Stops};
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
const SKIPS_IF: &str = "skipIf";
const RUNS_IF: &str = "runIf";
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

struct Group {
    title: String,
    end: usize,
    marks: Vec<Mark>,
}

struct Called {
    opening: usize,
    is_a_group: bool,
    marks: Vec<Mark>,
}

pub fn tests_in(source: &str) -> Vec<ReadTest> {
    let words = words(source, Language::Script);
    let mut found = Vec::new();
    let mut inside: Vec<Group> = Vec::new();
    let mut at = 0;
    while at < words.len() {
        inside.retain(|group| at < group.end);
        let Some((called, title)) = called_at(&words, at).and_then(|called| {
            let title = title_after(&words, called.opening)?;
            Some((called, title))
        }) else {
            at += 1;
            continue;
        };
        let end = after_group(&words, called.opening);
        if called.is_a_group {
            inside.push(Group {
                title: title.text,
                end,
                marks: called.marks,
            });
            at = title.end;
            continue;
        }
        let after_the_title = &words[title.end..end.max(title.end)];
        found.push(ReadTest {
            name: inside
                .iter()
                .map(|group| group.title.as_str())
                .chain([title.text.as_str()])
                .collect::<Vec<_>>()
                .join(INSIDE_A_GROUP),
            marks: called
                .marks
                .into_iter()
                .chain(inside.iter().flat_map(|group| group.marks.iter().cloned()))
                .chain(skips_from_inside(after_the_title))
                .collect(),
            code: joined(&words[called.opening..end]),
            body: (!is_empty(after_the_title)).then(|| joined(after_the_title)),
        });
        at = end;
    }
    found
}

struct Title {
    text: String,
    end: usize,
}

fn title_after(words: &[Word<'_>], opening: usize) -> Option<Title> {
    let first = words.get(opening + 1)?;
    if first.is_quoted() {
        return Some(Title {
            text: first.unquoted().to_owned(),
            end: opening + 2,
        });
    }
    let arguments = arguments_after(words, opening);
    let (title, others) = arguments.split_first()?;
    let runs_something = others
        .iter()
        .any(|argument| is_a_function(&words[argument.clone()]));
    (!title.is_empty() && runs_something).then(|| Title {
        text: closely_joined(&words[title.clone()]),
        end: title.end,
    })
}

fn arguments_after(words: &[Word<'_>], opening: usize) -> Vec<Range<usize>> {
    let end = after_group(words, opening).saturating_sub(1);
    let mut found = Vec::new();
    let mut begins = opening + 1;
    let mut at = begins;
    while at < end {
        match text(words, at) {
            "," => {
                found.push(begins..at);
                at += 1;
                begins = at;
            }
            "(" | "[" | "{" => at = after_group(words, at),
            _ => at += 1,
        }
    }
    if begins < end {
        found.push(begins..end);
    }
    found
}

fn is_a_function(argument: &[Word<'_>]) -> bool {
    let begins = usize::from(text(argument, 0) == "async");
    if text(argument, begins) == "function" {
        return true;
    }
    let mut at = begins;
    while at < argument.len() {
        match text(argument, at) {
            "=" if text(argument, at + 1) == ">" => return true,
            "(" | "[" | "{" => at = after_group(argument, at),
            _ => at += 1,
        }
    }
    false
}

fn closely_joined(words: &[Word<'_>]) -> String {
    let mut joined = String::new();
    let mut follows_a_name = false;
    for word in words {
        if follows_a_name && word.is_a_name() {
            joined.push(' ');
        }
        joined.push_str(word.text);
        follows_a_name = word.is_a_name();
    }
    joined
}

fn how_it_stops(how: &str, condition: &str) -> Option<Stops> {
    Some(match how {
        "skip" | "todo" | "fixme" => Stops::Always,
        "failing" | "fails" => Stops::OnlyItsFailure,
        SKIPS_IF => Stops::always_if(condition == "true"),
        RUNS_IF => Stops::always_if(condition == "false"),
        _ => return None,
    })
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
        marks: SWITCHED_OFF
            .contains(&first)
            .then(|| Mark::new(first, Stops::Always, place(words, at)))
            .into_iter()
            .collect(),
    };
    let mut path = first.to_owned();
    while text(words, called.opening) == "." {
        let how = text(words, called.opening + 1);
        path = format!("{path}.{how}");
        let condition = text(words, called.opening + 3);
        if let Some(stops) = how_it_stops(how, condition) {
            let named = place(words, called.opening + 1);
            called.marks.push(Mark::new(path.clone(), stops, named));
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

fn skips_from_inside(words: &[Word<'_>]) -> Vec<Mark> {
    let mut found = Vec::new();
    let mut blocks = 0usize;
    for (at, on) in words.iter().enumerate() {
        match on.text {
            "{" => blocks += 1,
            "}" => blocks = blocks.saturating_sub(1),
            _ => {}
        }
        let does = text(words, at + 2);
        let is_called = text(words, at + 1) == "." && text(words, at + 3) == "(";
        if !is_called || !SKIPS_FROM_INSIDE.contains(&on.text) || !["skip", "fixme"].contains(&does)
        {
            continue;
        }
        let takes_no_condition = words.get(at + 4).is_some_and(|given| {
            given.is_quoted()
                || given.text == ")"
                || given.text == "true" && [",", ")"].contains(&text(words, at + 5))
        });
        let is_always = blocks <= 1 && takes_no_condition && begins_a_statement(words, at);
        found.push(Mark::new(
            format!("{}.{does}", on.text),
            Stops::always_if(is_always),
            place(words, at + 2),
        ));
    }
    found
}

fn begins_a_statement(words: &[Word<'_>], at: usize) -> bool {
    let Some(before) = at.checked_sub(1) else {
        return true;
    };
    match text(words, before) {
        ";" | "{" | "}" | ">" => true,
        "return" | "await" => begins_a_statement(words, before),
        _ => words[at].begins_a_line,
    }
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
        let read = tests_in(source);
        let read: Vec<_> = read
            .iter()
            .map(|test| (test.name.as_str(), test.marked(), test.body.is_none()))
            .collect();
        let wanted = [
            ("a > adds %d", vec![], false),
            ("a > b ${c}", vec![("xit", Stops::Always)], false),
            (
                "a > d > e",
                vec![("test.describe.skip", Stops::Always)],
                false,
            ),
            ("f", vec![("test.skip", Stops::Sometimes)], false),
            ("g", vec![("it.skipIf", Stops::Sometimes)], false),
            ("h", vec![], false),
            ("i", vec![("it.todo", Stops::Always)], true),
        ];
        assert_eq!(read, wanted);
    }

    #[test]
    fn a_group_or_test_is_read_with_its_mark_whatever_its_title_is() {
        let source = "describe.skip(CartService, () => { it('adds', () => { go(); }); });\nxdescribe(CartService.name, function () { it(`a`, () => { go(); }); });\ndescribe(typeof Cart, { timeout: 5 }, async () => {\n  it.skip(names[0], (done) => { go(); });\n  test.skip(({ browserName }) => browserName === 'webkit', 'x');\n  test.skip(slow, 'x');\n  it('b', () => { go(); });\n});\nit('c', (t) => {\n  t.skip('x')\n  go()\n});\n";
        let read = tests_in(source);
        let read: Vec<_> = read
            .iter()
            .map(|test| (test.name.as_str(), test.marked()))
            .collect();
        let wanted = [
            ("CartService > adds", vec![("describe.skip", Stops::Always)]),
            ("CartService.name > a", vec![("xdescribe", Stops::Always)]),
            ("typeof Cart > names[0]", vec![("it.skip", Stops::Always)]),
            ("typeof Cart > b", vec![]),
            ("c", vec![("t.skip", Stops::Always)]),
        ];
        assert_eq!(read, wanted);
    }
}
