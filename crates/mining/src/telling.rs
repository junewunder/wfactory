use std::borrow::Cow;

use lane::FailedCheckStep;
use regex::{Captures, Regex};

const GATE_SAYS: &str = "Error: ";
const GATE_LISTS: &str = " failed:";
const GATE_NAMES_A_TEST: &str = "failed test: ";
const LOCATED: &str = "--> ";
const NOTE: &str = "= note:";

const FAILED_TEST: &str = r"(?m)^test (.+?)(?: \(line \d+\))?(?: - should panic)? \.\.\. FAILED$";
const LISTED_TESTS: &str = r"(?m)^failures:\n((?:    \S.*\n)+)\ntest result: FAILED";
const LINE_IN_A_DOC_TEST: &str = r" \(line \d+\)$";
const ERROR: &str = r"^error(?:\[|:|\s)";
const ONLY_SAYS_SOMETHING_FAILED: &str = r"^error: (?:could not compile |(?:doc)?test failed, to rerun|aborting due to |build failed|\d+ targets? failed)";
const LINT_IN_A_LINK: &str = r"/rust-clippy/\S*#(\w+)";
const LINT_IN_A_NOTE: &str = r"`(?:-[DFW] |#\[(?:deny|forbid|warn)\()([\w:-]+)";
const VARIES: &str = r#"(?x)
    (?<quoted> "(?:\\.|[^"\\])*" | `[^`]*` | \B'.+?'\B | “[^”]*” )
  | (?<path>
      (?:\w+://)?[\w.@~+-]*(?:/[\w.@~+-]*[\w@~+-])+/?(?::\d+)*
    | \b[\w-]+\.(?:rs|md|mmd|toml|lock|jsonl?|py|sh|txt|ya?ml|sql|[jt]s)\b(?::\d+)*
    )
  | (?<hash> \b[0-9a-f]{7,64}\b )
  | (?<number> \b\d\w*(?:\.\d\w*)* )
"#;
const LISTS_OF_ONE_KIND: [(&str, &str); 3] = [
    (r"<path>(?:(?:, | and |, and )<path>)+", "<path>"),
    (r"<text>(?:(?:, | and |, and )<text>)+", "<text>"),
    (r"<n>(?:(?:, | and |, and )<n>)+", "<n>"),
];
const NUMBER: &str = r"\d+";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Telling {
    pub(crate) line: String,
    pub(crate) text: String,
    pub(crate) lint: Option<String>,
}

impl Telling {
    fn name(name: &str) -> Telling {
        Telling {
            line: name.to_owned(),
            text: name.to_owned(),
            lint: None,
        }
    }
}

pub(crate) struct Rules {
    failed_test: Regex,
    listed_tests: Regex,
    line_in_a_doc_test: Regex,
    error: Regex,
    only_says_something_failed: Regex,
    lint_in_a_link: Regex,
    lint_in_a_note: Regex,
    varies: Regex,
    lists_of_one_kind: Vec<(Regex, &'static str)>,
    number: Regex,
}

impl Rules {
    pub(crate) fn new() -> Result<Rules, regex::Error> {
        Ok(Rules {
            failed_test: Regex::new(FAILED_TEST)?,
            listed_tests: Regex::new(LISTED_TESTS)?,
            line_in_a_doc_test: Regex::new(LINE_IN_A_DOC_TEST)?,
            error: Regex::new(ERROR)?,
            only_says_something_failed: Regex::new(ONLY_SAYS_SOMETHING_FAILED)?,
            lint_in_a_link: Regex::new(LINT_IN_A_LINK)?,
            lint_in_a_note: Regex::new(LINT_IN_A_NOTE)?,
            varies: Regex::new(VARIES)?,
            lists_of_one_kind: LISTS_OF_ONE_KIND
                .into_iter()
                .map(|(list, one)| Ok((Regex::new(list)?, one)))
                .collect::<Result<_, regex::Error>>()?,
            number: Regex::new(NUMBER)?,
        })
    }

    pub(crate) fn telling(&self, failed: &FailedCheckStep) -> Vec<Telling> {
        if !failed.failures.is_empty() {
            return failed
                .failures
                .iter()
                .map(|name| Telling::name(name))
                .collect();
        }
        let Some(exit) = failed.exit else {
            return vec![self.message(&failed.why)];
        };
        let told = self.told_by(&failed.output_tail);
        if told.is_empty() && failed.why != format!("exit {exit}") {
            return vec![self.message(&failed.why)];
        }
        told
    }

    fn told_by(&self, tail: &str) -> Vec<Telling> {
        let lines: Vec<&str> = tail.lines().collect();
        let mut told: Vec<Telling> = self
            .failed_tests(tail, &lines)
            .into_iter()
            .map(Telling::name)
            .collect();
        told.extend(self.located_errors(&lines));
        if told.is_empty() {
            told = lines
                .iter()
                .filter(|line| {
                    self.error.is_match(line) && !self.only_says_something_failed.is_match(line)
                })
                .map(|line| self.message(line))
                .collect();
        }
        if told.is_empty() {
            told = gates_message(&lines)
                .into_iter()
                .map(|line| self.message(line))
                .collect();
        }
        told
    }

    fn failed_tests<'t>(&self, tail: &'t str, lines: &[&'t str]) -> Vec<&'t str> {
        let named_by_the_gate: Vec<&str> = listed_by_the_gate(lines)
            .iter()
            .chain(
                lines
                    .iter()
                    .filter(|line| line.starts_with(GATE_NAMES_A_TEST)),
            )
            .map(|line| line.strip_prefix(GATE_NAMES_A_TEST).unwrap_or(line))
            .collect();
        if !named_by_the_gate.is_empty() {
            return named_by_the_gate;
        }
        let failed = self
            .failed_test
            .captures_iter(tail)
            .filter_map(|found| found.get(1))
            .map(|name| name.as_str());
        let listed = self
            .listed_tests
            .captures_iter(tail)
            .filter_map(|found| found.get(1))
            .flat_map(|names| names.as_str().lines())
            .map(|name| {
                let name = name.trim();
                self.line_in_a_doc_test
                    .find(name)
                    .map_or(name, |line| &name[..line.start()])
            });
        failed.chain(listed).collect()
    }

    fn located_errors(&self, lines: &[&str]) -> Vec<Telling> {
        lines
            .split(|line| line.trim().is_empty())
            .filter_map(|block| {
                let start = block.iter().position(|line| self.error.is_match(line))?;
                let block = &block[start..];
                block
                    .iter()
                    .any(|line| line.trim_start().starts_with(LOCATED))
                    .then(|| Telling {
                        lint: self.lint_of(block),
                        ..self.message(block[0])
                    })
            })
            .collect()
    }

    fn lint_of(&self, block: &[&str]) -> Option<String> {
        let named =
            |rule: &Regex, line: &str| Some(rule.captures(line)?.get(1)?.as_str().to_owned());
        block
            .iter()
            .find_map(|line| named(&self.lint_in_a_link, line))
            .map(|lint| format!("clippy::{lint}"))
            .or_else(|| {
                block
                    .iter()
                    .filter(|line| line.trim_start().starts_with(NOTE))
                    .find_map(|line| named(&self.lint_in_a_note, line))
                    .map(|lint| lint.replace('-', "_"))
            })
    }

    fn message(&self, line: &str) -> Telling {
        Telling {
            line: line.trim().to_owned(),
            text: self.without_what_varies(line.trim()),
            lint: None,
        }
    }

    pub(crate) fn without_what_varies(&self, line: &str) -> String {
        let placeholders = self.varies.replace_all(line, |found: &Captures<'_>| {
            let whole = &found[0];
            let has = |wanted: fn(&char) -> bool| whole.chars().any(|c| wanted(&c));
            if found.name("quoted").is_some() {
                return Cow::Borrowed("<text>");
            }
            if found.name("path").is_some() {
                return if has(char::is_ascii_alphabetic) {
                    Cow::Borrowed("<path>")
                } else {
                    Cow::Owned(self.number.replace_all(whole, "<n>").into_owned())
                };
            }
            if has(char::is_ascii_digit) {
                Cow::Borrowed("<n>")
            } else {
                Cow::Owned(whole.to_owned())
            }
        });
        self.lists_of_one_kind
            .iter()
            .fold(placeholders.into_owned(), |text, (list, one)| {
                list.replace_all(&text, *one).into_owned()
            })
    }
}

fn gates_paragraph<'t, 'l>(lines: &'l [&'t str]) -> &'l [&'t str] {
    let Some(start) = lines.iter().rposition(|line| line.starts_with(GATE_SAYS)) else {
        return &[];
    };
    let said = &lines[start..];
    let end = said.iter().position(|line| line.trim().is_empty());
    &said[..end.unwrap_or(said.len())]
}

fn listed_by_the_gate<'t, 'l>(lines: &'l [&'t str]) -> &'l [&'t str] {
    match gates_paragraph(lines) {
        [first, listed @ ..] if first.ends_with(GATE_LISTS) => listed,
        _ => &[],
    }
}

fn gates_message<'t>(lines: &[&'t str]) -> Vec<&'t str> {
    let said = gates_paragraph(lines);
    let said = match said {
        [first, rest @ ..] if first.ends_with(':') && !rest.is_empty() => rest,
        _ => said,
    };
    said.iter()
        .filter(|line| !line.starts_with(char::is_whitespace))
        .map(|line| line.strip_prefix(GATE_SAYS).unwrap_or(line))
        .collect()
}
