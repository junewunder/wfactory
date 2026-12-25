use std::path::{Path, PathBuf};
use std::process::Command;

mod audit;
mod bench;
mod folders;
mod stand_in;

pub use audit::{Audit, Reading, Review, Row, Said, Stricter, Totals};
pub use bench::{
    Bench, Comparison, Given, Implementation, Inputs, KnownDisagreement, OwnTests, Tests, Verdict,
    Wrong,
};
pub use folders::FOLDER_FUNCTIONS;
pub use stand_in::{ASKS_AGAIN_FOR, ASKS_FOR, Answer, DID_NOT_PASS, stand_in};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Payload {
    pub function: String,
}

pub struct Function {
    pub name: &'static str,
    pub description: &'static str,
    pub signature: &'static str,
    pub covered: Inputs<'static>,
    pub known_disagreements: &'static [KnownDisagreement],
    pub tests: &'static str,
    pub stricter_tests: &'static str,
    pub right: &'static [Implementation],
    pub wrong: &'static [Wrong],
}

const ASCII_TEXTS: &str = r#"itertools.chain(
    itertools.product(map("".join, itertools.product(map(chr, range(128)), repeat=2))),
    (("".join(some),) for length in range(5) for some in itertools.product("aB0_ -", repeat=length)),
)"#;

pub const FUNCTIONS: [Function; 5] = [
    Function {
        name: "slugify",
        description: "Lowercase the text, join each run of letters and digits with a single dash, and drop everything else. The text is ASCII.",
        signature: "text",
        covered: Inputs {
            listed_by: ASCII_TEXTS,
            given: Given::AsArguments,
        },
        known_disagreements: &[],
        tests: r#"    def test_words_join_with_dashes(self):
        self.assertEqual(slugify("Hello, World!"), "hello-world")

    def test_spaces_and_dashes_at_the_ends_go(self):
        self.assertEqual(slugify("  -a  b- "), "a-b")

    def test_nothing_left_is_empty(self):
        self.assertEqual(slugify("!!"), "")
"#,
        stricter_tests: r#"    def test_an_underscore_separates_words(self):
        self.assertEqual(slugify("snake_case"), "snake-case")

    def test_digits_stay(self):
        self.assertEqual(slugify("Chapter 12, part 3b"), "chapter-12-part-3b")

    def test_a_long_gap_is_one_dash(self):
        self.assertEqual(slugify("...one -_- TWO..."), "one-two")
"#,
        right: &[
            Implementation {
                name: "joined runs",
                code: r#"import re


def slugify(text):
    return "-".join(re.findall(r"[a-z0-9]+", text.lower()))
"#,
            },
            Implementation {
                name: "replaced gaps",
                code: r#"import re


def slugify(text):
    return re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")
"#,
            },
        ],
        wrong: &[
            Wrong {
                implementation: Implementation {
                    name: "unchanged",
                    code: r#"def slugify(text):
    return text
"#,
                },
                mistake: "It returns the text as it came.",
                own_tests: OwnTests::Catch,
            },
            Wrong {
                implementation: Implementation {
                    name: "keeps underscores",
                    code: r#"import re


def slugify(text):
    return "-".join(re.findall(r"\w+", text.lower()))
"#,
                },
                mistake: "It counts an underscore as a letter, so snake_case stays one word.",
                own_tests: OwnTests::Miss,
            },
            Wrong {
                implementation: Implementation {
                    name: "drops digits",
                    code: r#"import re


def slugify(text):
    return "-".join(re.findall(r"[a-z]+", text.lower()))
"#,
                },
                mistake: "It drops digits along with the punctuation.",
                own_tests: OwnTests::Miss,
            },
        ],
    },
    Function {
        name: "clamp",
        description: "Return value limited to the range from low to high, both included.",
        signature: "value, low, high",
        covered: Inputs {
            listed_by: "[(value, low, high) for value, low, high in itertools.product(range(-2, 3), repeat=3) if low <= high]",
            given: Given::AsArguments,
        },
        known_disagreements: &[],
        tests: r#"    def test_inside_stays(self):
        self.assertEqual(clamp(5, 1, 9), 5)

    def test_outside_moves_to_the_nearest_end(self):
        self.assertEqual(clamp(-3, 1, 9), 1)
        self.assertEqual(clamp(30, 1, 9), 9)
"#,
        stricter_tests: r#"    def test_zero_outside_the_range_moves(self):
        self.assertEqual(clamp(0, 1, 9), 1)
        self.assertEqual(clamp(0, -9, -1), -1)

    def test_zero_can_be_the_answer(self):
        self.assertEqual(clamp(0, -1, 9), 0)
        self.assertEqual(clamp(-3, 0, 9), 0)

    def test_both_ends_are_in_the_range(self):
        self.assertEqual(clamp(1, 1, 9), 1)
        self.assertEqual(clamp(9, 1, 9), 9)
        self.assertEqual(clamp(7, 4, 4), 4)
"#,
        right: &[
            Implementation {
                name: "nested bounds",
                code: r#"def clamp(value, low, high):
    return max(low, min(high, value))
"#,
            },
            Implementation {
                name: "middle of three",
                code: r#"def clamp(value, low, high):
    return sorted((low, value, high))[1]
"#,
            },
        ],
        wrong: &[
            Wrong {
                implementation: Implementation {
                    name: "unchanged",
                    code: r#"def clamp(value, low, high):
    return value
"#,
                },
                mistake: "It returns the value even when that is outside the range.",
                own_tests: OwnTests::Catch,
            },
            Wrong {
                implementation: Implementation {
                    name: "lets zero through",
                    code: r#"def clamp(value, low, high):
    return value and max(low, min(high, value))
"#,
                },
                mistake: "It returns 0 for a value of 0 even when the range does not hold 0.",
                own_tests: OwnTests::Miss,
            },
            Wrong {
                implementation: Implementation {
                    name: "never answers zero",
                    code: r#"def clamp(value, low, high):
    return max(low, min(high, value)) or 1
"#,
                },
                mistake: "It returns 1 where the right answer is 0.",
                own_tests: OwnTests::Miss,
            },
        ],
    },
    Function {
        name: "chunks",
        description: "Split a list into lists of size items, the last one shorter if needed; a size below 1 raises ValueError.",
        signature: "items, size",
        covered: Inputs {
            listed_by: "[(list(range(length)), size) for length in range(7) for size in range(-2, 9)]",
            given: Given::AsArguments,
        },
        known_disagreements: &[],
        tests: r#"    def test_the_last_chunk_is_shorter(self):
        self.assertEqual(chunks([1, 2, 3, 4, 5], 2), [[1, 2], [3, 4], [5]])

    def test_an_empty_list_has_no_chunks(self):
        self.assertEqual(chunks([], 3), [])

    def test_a_size_below_one_is_refused(self):
        with self.assertRaises(ValueError):
            chunks([1], 0)
"#,
        stricter_tests: r#"    def test_every_size_below_one_is_refused(self):
        self.assertRaises(ValueError, chunks, [1, 2], 0)
        self.assertRaises(ValueError, chunks, [1, 2], -1)
        self.assertRaises(ValueError, chunks, [], 0)

    def test_an_even_split_has_no_short_chunk(self):
        self.assertEqual(chunks([1, 2, 3, 4], 2), [[1, 2], [3, 4]])

    def test_a_size_past_the_end_gives_one_chunk(self):
        self.assertEqual(chunks([1, 2], 5), [[1, 2]])
"#,
        right: &[
            Implementation {
                name: "sliced by steps",
                code: r#"def chunks(items, size):
    if size < 1:
        raise ValueError(size)
    return [items[start:start + size] for start in range(0, len(items), size)]
"#,
            },
            Implementation {
                name: "filled one by one",
                code: r#"def chunks(items, size):
    if size < 1:
        raise ValueError(size)
    found = []
    for item in items:
        if not found or len(found[-1]) == size:
            found.append([])
        found[-1].append(item)
    return found
"#,
            },
        ],
        wrong: &[
            Wrong {
                implementation: Implementation {
                    name: "drops the short chunk",
                    code: r#"def chunks(items, size):
    if size < 1:
        raise ValueError(size)
    return [items[start:start + size] for start in range(0, len(items) - size + 1, size)]
"#,
                },
                mistake: "It leaves out the last chunk when that is shorter than the rest.",
                own_tests: OwnTests::Catch,
            },
            Wrong {
                implementation: Implementation {
                    name: "accepts a negative size",
                    code: r#"def chunks(items, size):
    return [items[start:start + size] for start in range(0, len(items), size)]
"#,
                },
                mistake: "It returns no chunks for a negative size instead of raising ValueError.",
                own_tests: OwnTests::Miss,
            },
        ],
    },
    Function {
        name: "is_palindrome",
        description: "Say whether the text reads the same backwards, counting only letters and digits and ignoring case. The text is ASCII.",
        signature: "text",
        covered: Inputs {
            listed_by: ASCII_TEXTS,
            given: Given::AsArguments,
        },
        known_disagreements: &[KnownDisagreement {
            between: ["reversed copy", "paired from both ends"],
            input: "'İ'",
            why: "Lower-casing İ gives an i and a combining dot, and only the reversed copy drops the dot. The description covers ASCII text, so neither answer is wrong.",
        }],
        tests: r#"    def test_case_and_punctuation_do_not_count(self):
        self.assertTrue(is_palindrome("A man, a plan, a canal: Panama"))

    def test_a_plain_word(self):
        self.assertFalse(is_palindrome("palindrome"))
"#,
        stricter_tests: r#"    def test_digits_count(self):
        self.assertTrue(is_palindrome("12 / 21"))
        self.assertFalse(is_palindrome("1a2"))

    def test_the_middle_counts(self):
        self.assertFalse(is_palindrome("abca"))

    def test_an_odd_length(self):
        self.assertTrue(is_palindrome("Racecar!"))
"#,
        right: &[
            Implementation {
                name: "reversed copy",
                code: r#"def is_palindrome(text):
    kept = [letter for letter in text.lower() if letter.isalnum()]
    return kept == kept[::-1]
"#,
            },
            Implementation {
                name: "paired from both ends",
                code: r#"def is_palindrome(text):
    kept = "".join(filter(str.isalnum, text)).lower()
    return all(kept[at] == kept[-1 - at] for at in range(len(kept) // 2))
"#,
            },
        ],
        wrong: &[
            Wrong {
                implementation: Implementation {
                    name: "counts everything",
                    code: r#"def is_palindrome(text):
    return text == text[::-1]
"#,
                },
                mistake: "It compares case, spaces and punctuation too.",
                own_tests: OwnTests::Catch,
            },
            Wrong {
                implementation: Implementation {
                    name: "ignores digits",
                    code: r#"def is_palindrome(text):
    kept = [letter for letter in text.lower() if letter.isalpha()]
    return kept == kept[::-1]
"#,
                },
                mistake: "It leaves digits out of the comparison, so 1a2 reads as a palindrome.",
                own_tests: OwnTests::Miss,
            },
            Wrong {
                implementation: Implementation {
                    name: "compares only the ends",
                    code: r#"def is_palindrome(text):
    kept = [letter for letter in text.lower() if letter.isalnum()]
    return kept[:1] == kept[-1:]
"#,
                },
                mistake: "It compares only the first and last characters that count.",
                own_tests: OwnTests::Miss,
            },
        ],
    },
    Function {
        name: "roman",
        description: "Write a whole number from 1 to 3999 in Roman numerals, using subtractive pairs such as IV and CM; a number outside that range raises ValueError.",
        signature: "number",
        covered: Inputs {
            listed_by: "[(number,) for number in range(-3, 4004)]",
            given: Given::AsArguments,
        },
        known_disagreements: &[],
        tests: r#"    def test_small_numbers(self):
        self.assertEqual(roman(4), "IV")
        self.assertEqual(roman(9), "IX")

    def test_a_large_number(self):
        self.assertEqual(roman(1994), "MCMXCIV")
"#,
        stricter_tests: r#"    def test_numbers_outside_the_range_are_refused(self):
        self.assertRaises(ValueError, roman, 0)
        self.assertRaises(ValueError, roman, -1)
        self.assertRaises(ValueError, roman, 4000)

    def test_both_ends_of_the_range(self):
        self.assertEqual(roman(1), "I")
        self.assertEqual(roman(3999), "MMMCMXCIX")

    def test_every_subtractive_pair(self):
        self.assertEqual(roman(444), "CDXLIV")
        self.assertEqual(roman(999), "CMXCIX")

    def test_numerals_that_only_add(self):
        self.assertEqual(roman(2378), "MMCCCLXXVIII")
"#,
        right: &[
            Implementation {
                name: "largest first",
                code: r#"PAIRS = [
    (1000, "M"), (900, "CM"), (500, "D"), (400, "CD"),
    (100, "C"), (90, "XC"), (50, "L"), (40, "XL"),
    (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I"),
]


def roman(number):
    if not 1 <= number <= 3999:
        raise ValueError(number)
    written = ""
    for value, letters in PAIRS:
        written += letters * (number // value)
        number %= value
    return written
"#,
            },
            Implementation {
                name: "digit by digit",
                code: r#"def roman(number):
    if number < 1 or number > 3999:
        raise ValueError(number)
    ones = ["", "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX"]
    tens = ["", "X", "XX", "XXX", "XL", "L", "LX", "LXX", "LXXX", "XC"]
    hundreds = ["", "C", "CC", "CCC", "CD", "D", "DC", "DCC", "DCCC", "CM"]
    return "M" * (number // 1000) + hundreds[number // 100 % 10] + tens[number // 10 % 10] + ones[number % 10]
"#,
            },
        ],
        wrong: &[
            Wrong {
                implementation: Implementation {
                    name: "only adds",
                    code: r#"PAIRS = [(1000, "M"), (500, "D"), (100, "C"), (50, "L"), (10, "X"), (5, "V"), (1, "I")]


def roman(number):
    if not 1 <= number <= 3999:
        raise ValueError(number)
    written = ""
    for value, letters in PAIRS:
        written += letters * (number // value)
        number %= value
    return written
"#,
                },
                mistake: "It writes 4 as IIII, without subtractive pairs.",
                own_tests: OwnTests::Catch,
            },
            Wrong {
                implementation: Implementation {
                    name: "accepts 0",
                    code: r#"PAIRS = [
    (1000, "M"), (900, "CM"), (500, "D"), (400, "CD"),
    (100, "C"), (90, "XC"), (50, "L"), (40, "XL"),
    (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I"),
]


def roman(number):
    if not 0 <= number <= 3999:
        raise ValueError(number)
    written = ""
    for value, letters in PAIRS:
        written += letters * (number // value)
        number %= value
    return written
"#,
                },
                mistake: "It returns an empty string for 0 instead of raising ValueError.",
                own_tests: OwnTests::Miss,
            },
            Wrong {
                implementation: Implementation {
                    name: "accepts 4000",
                    code: r#"PAIRS = [
    (1000, "M"), (900, "CM"), (500, "D"), (400, "CD"),
    (100, "C"), (90, "XC"), (50, "L"), (40, "XL"),
    (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I"),
]


def roman(number):
    if not 1 <= number <= 4000:
        raise ValueError(number)
    written = ""
    for value, letters in PAIRS:
        written += letters * (number // value)
        number %= value
    return written
"#,
                },
                mistake: "It writes 4000 as MMMM instead of raising ValueError.",
                own_tests: OwnTests::Miss,
            },
        ],
    },
];

pub fn every_function() -> impl Iterator<Item = &'static Function> {
    const { &FUNCTIONS }
        .iter()
        .chain(const { &FOLDER_FUNCTIONS })
}

pub fn function_named(name: &str) -> Option<&'static Function> {
    every_function().find(|function| function.name == name)
}

impl Function {
    pub fn implementations(&self) -> impl Iterator<Item = &'static Implementation> {
        let wrong = self.wrong.iter().map(|wrong| &wrong.implementation);
        self.right.iter().chain(wrong)
    }

    pub fn known_disagreement(
        &self,
        between: [&str; 2],
        input: &str,
    ) -> Option<&'static KnownDisagreement> {
        self.known_disagreements
            .iter()
            .find(|known| known.between == between && known.input == input)
    }

    pub fn stub(&self) -> String {
        format!(
            "def {}({}):\n    raise NotImplementedError(\"{}\")\n",
            self.name, self.signature, self.name
        )
    }

    pub fn test_file(&self) -> String {
        self.test_file_holding(self.tests)
    }

    fn test_file_holding(&self, tests: &str) -> String {
        let class: String = self
            .name
            .split('_')
            .map(|word| {
                let mut letters = word.chars();
                letters.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(letters).collect()
                })
            })
            .collect();
        format!(
            r#"import os
import sys
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "src"))

from toy.{name} import {name}


class Test{class}(unittest.TestCase):
{tests}

if __name__ == "__main__":
    unittest.main()
"#,
            name = self.name,
        )
    }
}

pub const REVIEWED: &str = "reviewed";
pub const IMPLEMENTER_ENV: &str = "TOY_IMPLEMENTER";
pub const CODEX_HOOKS_ENV: &str = "TOY_CODEX_HOOKS";
pub const GREETS: &str = "greets";

pub const WHOLE: &str = "whole";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Whole {
    pub functions: Vec<String>,
}

pub fn unwritten_among(tree: &Path, functions: &[String]) -> Result<String, Error> {
    let files = function_files(tree)?;
    let mut unwritten = Vec::new();
    for name in functions {
        match files.iter().find(|file| &file.name == name) {
            Some(file) if file.is_written() => {}
            Some(_) => unwritten.push(name.clone()),
            None => return Err(format!("src/toy/{name}.py is not in the tree").into()),
        }
    }
    Ok(unwritten.join("\n"))
}

pub const WAITS: &str = "waits";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Waits {
    pub question: String,
}

pub const ADDS_A_CHECK: &str = "adds-a-check";
pub const CHECKS_DIR: &str = "checks";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddsACheck {
    pub check: String,
    pub question: String,
    pub observes: bool,
}

pub fn checks_in(tree: &Path) -> Result<Vec<String>, Error> {
    let dir = tree.join(CHECKS_DIR);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(|error| format!("{}: {error}", dir.display()))? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "sh")
            && let Some(name) = path.file_stem().and_then(|stem| stem.to_str())
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

pub fn check_script(name: &str) -> String {
    format!("{CHECKS_DIR}/{name}.sh")
}

pub const STARTS: &str = "starts";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Starts {
    pub seconds: u32,
}

pub const SESSION_STARTS: &str = "session-starts";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionStarts {
    pub seconds: u32,
}

pub const BUILT: &str = "built";
pub const LISTING: &str = "listing";
pub const LISTING_FILE: &str = "listing/tests.txt";

pub const STORE_IN_REPO: &str = ".wf/builds";

pub fn store_of(repo: &Path) -> PathBuf {
    repo.join(STORE_IN_REPO)
}

pub const NOT_WRITTEN: &str = "raise NotImplementedError";

pub struct FunctionFile {
    pub name: String,
    pub code: String,
}

impl FunctionFile {
    pub fn is_written(&self) -> bool {
        !self.code.contains(NOT_WRITTEN)
    }
}

pub fn function_files(tree: &Path) -> Result<Vec<FunctionFile>, Error> {
    let dir = tree.join("src").join("toy");
    let mut found = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(|error| format!("{}: {error}", dir.display()))? {
        let path = entry?.path();
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if path.extension().is_none_or(|extension| extension != "py") || name.starts_with('_') {
            continue;
        }
        found.push(FunctionFile {
            name: name.to_owned(),
            code: std::fs::read_to_string(&path)?,
        });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

pub fn test_module(name: &str) -> String {
    format!("tests.test_{name}")
}

pub fn reads_of(name: &str) -> [String; 4] {
    [
        String::from("src/toy/__init__.py"),
        String::from("src/toy/_*.py"),
        format!("src/toy/{name}.py"),
        format!("tests/test_{name}.py"),
    ]
}

pub fn landing_test_modules(tree: &Path) -> Result<Vec<String>, Error> {
    landing_test_modules_among(tree, &[])
}

pub fn landing_test_modules_among(tree: &Path, among: &[String]) -> Result<Vec<String>, Error> {
    let mut names: Vec<String> = function_files(tree)?
        .into_iter()
        .filter(FunctionFile::is_written)
        .filter(|file| among.is_empty() || among.contains(&file.name))
        .map(|file| file.name)
        .collect();
    names.sort();
    Ok(names.iter().map(|name| test_module(name)).collect())
}

pub const LANDING_TESTS_BIN: &str = "toy-landing-tests";

pub const SCOPES_ENV: &str = "TOY_SCOPES";
pub const VARIANT_ENV: &str = "TOY_VARIANT";
pub const VARIANT_WORKER_ENV: &str = "TOY_VARIANT_WORKER";
pub const PASSES_THE_WORKER: &str = "passes-the-worker";
pub const NEEDS_THE_WORKER: &str = "needs-the-worker";
pub const REQUIRES_ENV: &str = "TOY_REQUIRES";
pub const BACKUPS_ENV: &str = "TOY_BACKUPS";
pub const POLL_MS_ENV: &str = "TOY_POLL_MS";
pub const IDLE_MS_ENV: &str = "TOY_IDLE_MS";
pub const KEEPER_PATH_ENV: &str = "TOY_KEEPER_PATH";
pub const SHARED_CHANGE: &str = "shared-change";
pub const GATED_BY_TESTS: &str = "gated-by-tests";
pub const UNDOES: &str = "undo";
pub const UPDATES: &str = "update-harness";
pub const MANIFEST: &str = "examples/toy/Cargo.toml";
pub const SHARED_PATTERNS: [&str; 4] = [
    "src/toy/__init__.py",
    "src/toy/_*.py",
    "tests/**",
    ".gitignore",
];
pub const COMPILES_CHECK: &str = "compiles";
pub const LANDED_ON_THE_TIP: &str =
    "The shared change this function needed has landed on origin/main";

pub fn function_file(name: &str) -> String {
    format!("src/toy/{name}.py")
}

pub fn changed_between(tree: &Path, base: &str, commit: &str) -> Result<Vec<String>, Error> {
    let listed = git_output(
        tree,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            &format!("{base}...{commit}"),
        ],
    )?;
    Ok(listed.lines().map(String::from).collect())
}

pub fn scope_of(unit: &wf::Unit) -> String {
    unit.payload
        .get("function")
        .and_then(wf::Value::as_str)
        .map_or_else(|| String::from(wf::SHARED_SCOPE), String::from)
}

pub fn compiles_command() -> Vec<String> {
    ["python3", "-m", "compileall", "-q", "src", "tests"]
        .map(String::from)
        .to_vec()
}

pub fn inputs_for(name: &str, work_tree: &Path) -> Result<String, Error> {
    let test_file = format!("tests/test_{name}.py");
    let tests = std::fs::read_to_string(work_tree.join(&test_file))
        .map_err(|error| format!("{test_file}: {error}"))?;
    let others: Vec<String> = function_files(work_tree)?
        .into_iter()
        .filter(|file| file.name != name)
        .map(|file| {
            if file.is_written() {
                format!("- `{}`, written:\n\n```python\n{}```", file.name, file.code)
            } else {
                format!("- `{}`: not written yet", file.name)
            }
        })
        .collect();
    let others = if others.is_empty() {
        String::from("None.")
    } else {
        others.join("\n")
    };
    Ok(format!(
        "# Inputs for `{name}`\n\n## Its tests, {test_file}\n\n```python\n{tests}```\n\nRun them with `python3 -m unittest -q {}`.\n\n## The other functions in src/toy/\n\n{others}\n",
        test_module(name)
    ))
}

pub struct Seeded {
    pub origin: PathBuf,
    pub repo: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> Result<(), Error> {
    git_output(dir, args).map(drop)
}

fn git_output(dir: &Path, args: &[&str]) -> Result<String, Error> {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=toy-seed",
            "-c",
            "user.email=toy-seed@localhost",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()?;
    if output.status.success() {
        Ok(String::from_utf8(output.stdout)?)
    } else {
        Err(format!(
            "git {} in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into())
    }
}

pub fn seed(dir: &Path, names: &[&str]) -> Result<Seeded, Error> {
    let chosen: Vec<&Function> = every_function()
        .filter(|function| names.contains(&function.name))
        .collect();
    if chosen.len() != names.len() {
        let known: Vec<&str> = every_function().map(|function| function.name).collect();
        return Err(format!("{names:?} are not all among {known:?}").into());
    }
    let held: Vec<&str> = ["origin.git", "repo"]
        .into_iter()
        .filter(|name| dir.join(name).exists())
        .collect();
    if !held.is_empty() {
        let dir = dir.display();
        return Err(format!(
            "{dir} already holds {}, which seeding a toy makes: name another directory, or, if this is an earlier toy, remove {dir} first",
            held.join(" and ")
        )
        .into());
    }
    std::fs::create_dir_all(dir)?;
    let origin = dir.join("origin.git");
    let repo = dir.join("repo");
    git(dir, &["init", "-q", "--bare", "-b", "main", "origin.git"])?;
    git(dir, &["clone", "-q", "origin.git", "repo"])?;
    std::fs::create_dir_all(repo.join("src").join("toy"))?;
    std::fs::create_dir_all(repo.join("tests"))?;
    std::fs::write(repo.join(".gitignore"), ".wf/\n__pycache__/\n")?;
    std::fs::write(repo.join("src").join("toy").join("__init__.py"), "")?;
    for function in &chosen {
        std::fs::write(
            repo.join("src")
                .join("toy")
                .join(format!("{}.py", function.name)),
            function.stub(),
        )?;
        std::fs::write(
            repo.join("tests")
                .join(format!("test_{}.py", function.name)),
            function.test_file(),
        )?;
    }
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"])?;
    git(&repo, &["add", "-A"])?;
    git(&repo, &["commit", "-q", "-m", "seed the toy functions"])?;
    git(&repo, &["push", "-q", "origin", "main"])?;
    Ok(Seeded { origin, repo })
}

pub const FILE_UNWRITTEN: &str = "file-unwritten";
pub const REMOTE_BRANCH: &str = "origin/main";

pub fn unwritten_on_remote(root: &Path) -> Result<Vec<String>, Error> {
    git(root, &["fetch", "-q", "origin"])?;
    let listed = git_output(root, &["ls-tree", "--name-only", REMOTE_BRANCH, "src/toy/"])?;
    let mut unwritten = Vec::new();
    for path in listed.lines() {
        let Some(name) = path
            .strip_prefix("src/toy/")
            .and_then(|file| file.strip_suffix(".py"))
        else {
            continue;
        };
        if name.starts_with('_') {
            continue;
        }
        let code = git_output(root, &["show", &format!("{REMOTE_BRANCH}:{path}")])?;
        let file = FunctionFile {
            name: name.to_owned(),
            code,
        };
        if !file.is_written() {
            unwritten.push(file.name);
        }
    }
    let order = |name: &String| {
        every_function()
            .position(|function| function.name == name)
            .unwrap_or(usize::MAX)
    };
    unwritten.sort_by(|a, b| order(a).cmp(&order(b)).then_with(|| a.cmp(b)));
    Ok(unwritten)
}

pub fn file_unwritten(hand: &mut wf::Hand<'_>) -> Result<(), String> {
    let root = hand
        .root()
        .map_err(|error| format!("{error:#}"))?
        .to_path_buf();
    let unwritten = unwritten_on_remote(&root).map_err(|error| error.to_string())?;
    let now = hand.now();
    let units = hand
        .tracker()
        .list(None)
        .map_err(|error| error.to_string())?;
    if units.iter().any(|unit| {
        unit.kind == WHOLE && !matches!(unit.state, wf::UnitState::Done | wf::UnitState::Dropped)
    }) {
        return Ok(());
    }
    if unwritten.is_empty() {
        file_measuring(hand, &units, now)?;
    }
    for name in unwritten {
        let key = format!("toy/{name}");
        let dropped_last = units
            .iter()
            .filter(|unit| unit.key.as_deref() == Some(key.as_str()))
            .max_by_key(|unit| unit.id)
            .is_some_and(|unit| unit.state == wf::UnitState::Dropped);
        let open_under_another_key = units.iter().any(|unit| {
            unit.key.as_deref() != Some(key.as_str())
                && !matches!(unit.state, wf::UnitState::Done | wf::UnitState::Dropped)
                && unit.payload.get("function").and_then(wf::Value::as_str) == Some(name.as_str())
        });
        if dropped_last || open_under_another_key {
            continue;
        }
        let body = function_named(&name)
            .map_or("Implement it so that its tests pass.", |function| {
                function.description
            });
        let payload = wf::json!(Payload {
            function: name.clone(),
        });
        hand.tracker()
            .ensure(
                &key,
                &wf::NewUnit {
                    title: &format!("Write {name}"),
                    body,
                    kind: "unit",
                    payload: Some(&payload),
                    ..wf::NewUnit::default()
                },
                now,
            )
            .map_err(|error| format!("filing toy/{name}: {error}"))?;
    }
    Ok(())
}

pub const MEASURING: &str = "measure";
pub const MEASURING_KEY: &str = "toy/measure";
pub const MEASURING_TIP: &str = "tip";
pub const SUITE_CHECK: &str = "suite";

pub fn suite_command() -> Vec<String> {
    ["python3", "-m", "unittest", "discover", "-q", "-s", "tests"]
        .map(String::from)
        .to_vec()
}

fn file_measuring(
    hand: &mut wf::Hand<'_>,
    units: &[wf::Unit],
    now: wf::Timestamp,
) -> Result<(), String> {
    let at = hand
        .checks_at(REMOTE_BRANCH)
        .map_err(|error| format!("{error:#}"))?;
    if at.at_this_commit(SUITE_CHECK).is_some() {
        return Ok(());
    }
    let filed_for_this_tip = units.iter().any(|unit| {
        unit.kind == MEASURING
            && unit.payload.get(MEASURING_TIP).and_then(wf::Value::as_str) == Some(&at.commit)
    });
    if filed_for_this_tip {
        return Ok(());
    }
    let payload = wf::json!({ MEASURING_TIP: at.commit });
    hand.tracker()
        .ensure(
            MEASURING_KEY,
            &wf::NewUnit {
                title: "Measure the whole suite on main",
                body: "Every function is written: run the whole suite on the tip of main, which has no verdict of it yet.",
                kind: MEASURING,
                payload: Some(&payload),
                ..wf::NewUnit::default()
            },
            now,
        )
        .map_err(|error| format!("filing {MEASURING_KEY}: {error}"))?;
    Ok(())
}
