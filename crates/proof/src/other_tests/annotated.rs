use super::Language;
use super::words::{Word, after_group, block, joined, place, text, words};
use crate::marks::{Mark, Stops};
use crate::tests_seen::{INSIDE_A_MODULE, ReadTest};

const MARKS_A_TEST: [&str; 5] = [
    "Test",
    "ParameterizedTest",
    "RepeatedTest",
    "TestFactory",
    "TestTemplate",
];
const SWITCHES_OFF: &str = "Disabled";
const SWITCHED_OFF_IN_OLDER_ONES: &str = "Ignore";
const OPENS_A_CLASS: [&str; 5] = ["class", "interface", "object", "record", "enum"];

#[derive(Default)]
struct Marks {
    test: bool,
    switch_off: Vec<Mark>,
}

struct Block<'a> {
    class: Option<&'a str>,
    marks: Vec<Mark>,
}

pub fn tests_in(source: &str) -> Vec<ReadTest> {
    let words = words(source, Language::Annotated);
    let mut found = Vec::new();
    let mut inside: Vec<Block<'_>> = Vec::new();
    let mut class: Option<Block<'_>> = None;
    let mut marks = Marks::default();
    let mut at = 0;
    while let Some(word) = words.get(at) {
        let next = text(&words, at + 1);
        let is_a_member = at > 0 && [".", ":"].contains(&text(&words, at - 1));
        match word.text {
            "@" => {
                at = marks.read(&words, at);
                continue;
            }
            opens if OPENS_A_CLASS.contains(&opens) && !is_a_member => {
                class = Some(Block {
                    class: Some(next),
                    marks: std::mem::take(&mut marks).switch_off,
                });
            }
            "{" => {
                marks = Marks::default();
                inside.push(class.take().unwrap_or(Block {
                    class: None,
                    marks: Vec::new(),
                }));
            }
            "}" => {
                marks = Marks::default();
                inside.pop();
            }
            ";" => marks = Marks::default(),
            _ if next == "(" && marks.test && (word.is_a_name() || word.is_quoted()) => {
                let marks = std::mem::take(&mut marks);
                let (opening, after) = body_after(&words, after_group(&words, at + 1));
                found.push(ReadTest {
                    name: inside
                        .iter()
                        .filter_map(|block| block.class)
                        .chain([word.unquoted()])
                        .collect::<Vec<_>>()
                        .join(INSIDE_A_MODULE),
                    marks: marks
                        .switch_off
                        .into_iter()
                        .chain(inside.iter().flat_map(|block| block.marks.iter().cloned()))
                        .collect(),
                    code: joined(&words[at..after]),
                    body: block(&words[opening..after]),
                });
                at = after;
                continue;
            }
            "(" => {
                at = after_group(&words, at);
                continue;
            }
            _ => {}
        }
        at += 1;
    }
    found
}

fn body_after(words: &[Word<'_>], signature: usize) -> (usize, usize) {
    let opening = (signature..words.len())
        .find(|at| ["{", ";", "}"].contains(&text(words, *at)))
        .unwrap_or(words.len());
    match text(words, opening) {
        "{" => (opening, after_group(words, opening)),
        _ => (signature, opening),
    }
}

impl Marks {
    fn read(&mut self, words: &[Word<'_>], at: usize) -> usize {
        let mut last = at + 1;
        while text(words, last + 1) == "." {
            last += 2;
        }
        let name = text(words, last);
        let after = match text(words, last + 1) {
            "(" => after_group(words, last + 1),
            _ => last + 1,
        };
        if name.starts_with(SWITCHES_OFF) || name == SWITCHED_OFF_IN_OLDER_ONES {
            let is_always = [SWITCHES_OFF, SWITCHED_OFF_IN_OLDER_ONES].contains(&name);
            self.switch_off.push(Mark::new(
                format!("@{name}"),
                Stops::always_if(is_always),
                place(words, last),
            ));
        }
        if MARKS_A_TEST.contains(&name) {
            self.test = true;
            let not_enabled = words[last..after].windows(3).find(|three| {
                three
                    .iter()
                    .map(|word| word.text)
                    .eq(["enabled", "=", "false"])
            });
            if let Some(not_enabled) = not_enabled {
                self.switch_off.push(Mark::new(
                    format!("@{name}(enabled = false)"),
                    Stops::Always,
                    place(not_enabled, 0),
                ));
            }
        }
        after
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn methods_marked_as_tests_are_read_with_the_marks_on_them_and_their_class() {
        let source = "@Tag(\"x\")\nclass CartTest {\n  @Before void sets() { go(); }\n  @Test\n  @DisplayName(\"adds (\")\n  public void adds() throws IOException { go(); }\n  @org.junit.Ignore @Test void old() { go(); }\n  @Test(enabled = false) void off() { go(); }\n  @Nested @Disabled class Inner { @ParameterizedTest @ValueSource(ints = {1}) void each(int n) { go(); } }\n  void helper() { go(); }\n}\n";
        let kotlin = "class A {\n  @Test\n  fun `adds one`() = runTest { go() }\n  @Test fun next() { go() }\n}\n";
        let read = |source: &str| -> Vec<(String, Vec<Mark>)> {
            tests_in(source)
                .into_iter()
                .map(|test| (test.name, test.marks))
                .collect()
        };
        let named = |(name, by): (&str, Option<&str>)| {
            let marks = by.map(|by| Mark::new(by, Stops::Always, 0));
            (name.to_owned(), marks.into_iter().collect())
        };
        assert_eq!(
            read(source),
            [
                ("CartTest::adds", None),
                ("CartTest::old", Some("@Ignore")),
                ("CartTest::off", Some("@Test(enabled = false)")),
                ("CartTest::Inner::each", Some("@Disabled")),
            ]
            .map(named)
        );
        assert_eq!(
            read(kotlin),
            [("A::adds one", None), ("A::next", None)].map(named)
        );
    }
}
