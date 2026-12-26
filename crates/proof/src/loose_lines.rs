use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::changed_lines::ChangedLines;
use crate::new_tests::is_rust;
use crate::other_tests::Language;
use crate::rust_source::allowed_lints;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Loosens {
    SkipsATest,
    RunsOnlyThisTest,
    AllowsALint,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineAt {
    pub file: String,
    pub line: usize,
    pub text: String,
    pub seen_at: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LooseLine {
    pub loosens: Loosens,
    pub at: LineAt,
    says: String,
    before: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct LooseLines {
    pub added: Vec<LooseLine>,
    pub removed: Vec<LooseLine>,
}

struct Spelling {
    loosens: Loosens,
    files: Files,
    pattern: &'static str,
}

enum Files {
    TestsIn(Language),
    EndingIn(&'static [&'static str]),
}

const SPELLINGS: [Spelling; 12] = [
    Spelling {
        loosens: Loosens::SkipsATest,
        files: Files::TestsIn(Language::Script),
        pattern: r"\.(?:skip|todo|fixme|failing|fails|skipIf|runIf)\s*(?:[.(`<]|$)|(?:^|[^.\w$])x(?:it|test|specify|describe|context)\s*[.(`<]|\b(?:skip|todo)\s*:\s*(?:true\b|['\x22`])|\bignore\s*:\s*true\b",
    },
    Spelling {
        loosens: Loosens::RunsOnlyThisTest,
        files: Files::TestsIn(Language::Script),
        pattern: r"\.only\s*(?:[.(`<]|$)|(?:^|[^.\w$])f(?:it|test|describe|context)\s*[.(`<]|\bonly\s*:\s*true\b",
    },
    Spelling {
        loosens: Loosens::SkipsATest,
        files: Files::TestsIn(Language::Python),
        pattern: r"\bmark\.(?:skip|skipif|xfail)\b|\b(?:pytest|unittest)\.(?:skip|xfail|importorskip)\b|^\s*@(?:skip|skipif|xfail)\b|\b(?:skipIf|skipUnless|skipTest|SkipTest|expectedFailure)\b|\b__test__\s*=\s*False\b",
    },
    Spelling {
        loosens: Loosens::RunsOnlyThisTest,
        files: Files::TestsIn(Language::Python),
        pattern: r"\bmark\.(?:only|focus)\b",
    },
    Spelling {
        loosens: Loosens::SkipsATest,
        files: Files::TestsIn(Language::Go),
        pattern: r"\.(?:Skip|Skipf|SkipNow)\s*\(",
    },
    Spelling {
        loosens: Loosens::SkipsATest,
        files: Files::TestsIn(Language::Annotated),
        pattern: r"@(?:[\w.]+\.)?(?:Disabled\w*|Ignore)\b|\benabled\s*=\s*false\b",
    },
    Spelling {
        loosens: Loosens::AllowsALint,
        files: Files::EndingIn(&[
            "js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "vue", "svelte",
        ]),
        pattern: r"\b(?:eslint|oxlint)-disable|\btslint:disable|@ts-(?:ignore|nocheck|expect-error)\b|\bbiome-ignore",
    },
    Spelling {
        loosens: Loosens::AllowsALint,
        files: Files::EndingIn(&["py", "pyi"]),
        pattern: r"(?i)#.*?(?:\bnoqa\b|\b(?:type|pyright|ty):\s*ignore\b|\bpylint:\s*disable|\bmypy:\s*(?:ignore|disable|allow))",
    },
    Spelling {
        loosens: Loosens::AllowsALint,
        files: Files::EndingIn(&["go"]),
        pattern: r"//\s*nolint\b|//lint:(?:file-)?ignore\b",
    },
    Spelling {
        loosens: Loosens::AllowsALint,
        files: Files::EndingIn(&["java", "kt", "kts"]),
        pattern: r"@(?:file:)?Suppress(?:Warnings|Lint)?\b",
    },
    Spelling {
        loosens: Loosens::AllowsALint,
        files: Files::EndingIn(&["sh", "bash"]),
        pattern: r"#\s*shellcheck\s+disable=",
    },
    Spelling {
        loosens: Loosens::AllowsALint,
        files: Files::EndingIn(&["rb"]),
        pattern: r"#\s*rubocop:(?:disable|todo)\b",
    },
];

static READ: LazyLock<Vec<(&Spelling, Regex)>> = LazyLock::new(|| {
    SPELLINGS
        .iter()
        .filter_map(|spelling| Some((spelling, Regex::new(spelling.pattern).ok()?)))
        .collect()
});

impl Files {
    fn hold(&self, path: &Path) -> bool {
        match self {
            Files::TestsIn(language) => Language::of(path) == Some(*language),
            Files::EndingIn(endings) => path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| endings.contains(&extension)),
        }
    }
}

fn read_in(path: &Path) -> Vec<&'static (&'static Spelling, Regex)> {
    READ.iter()
        .filter(|(spelling, _)| spelling.files.hold(path))
        .collect()
}

pub fn may_hold_loose_lines(path: &Path) -> bool {
    is_rust(path) || SPELLINGS.iter().any(|spelling| spelling.files.hold(path))
}

impl LineAt {
    pub fn holding(file: &str, source: &str, at: usize) -> LineAt {
        let begins = source[..at].rfind('\n').map_or(0, |before| before + 1);
        LineAt {
            file: file.to_owned(),
            line: 1 + source[..begins].matches('\n').count(),
            text: source[begins..]
                .lines()
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            seen_at: source[begins..at].trim_start().chars().count(),
        }
    }

    pub fn is_the_line_of(&self, other: &LineAt) -> bool {
        (&self.file, self.line) == (&other.file, other.line)
    }
}

fn lints_allowed_on(changed: &[usize], file: &str, source: &str) -> Vec<LooseLine> {
    let line_of = |at: usize| source[..at].matches('\n').count();
    let is_changed = |line: &usize| changed.binary_search(line).is_ok();
    allowed_lints(source)
        .into_iter()
        .filter(|lint| {
            is_changed(&line_of(lint.at.start))
                || (line_of(lint.attribute.start)..=line_of(lint.attribute.end))
                    .any(|line| is_changed(&line))
        })
        .map(|lint| LooseLine {
            loosens: Loosens::AllowsALint,
            at: LineAt::holding(file, source, lint.at.end),
            says: format!("{}{}", lint.only_if, lint.name),
            before: lint.on,
        })
        .collect()
}

impl LooseLines {
    pub fn between(file: &str, before: &str, after: &str) -> LooseLines {
        let path = Path::new(file);
        if !may_hold_loose_lines(path) {
            return LooseLines::default();
        }
        let spellings = read_in(path);
        let (old, new) = (lines_of(before), lines_of(after));
        let changed = ChangedLines::between(&old, &new);
        if is_rust(path) {
            return LooseLines {
                removed: lints_allowed_on(&changed.removed, file, before),
                added: lints_allowed_on(&changed.added, file, after),
            };
        }
        let loose = |lines: &[&str], changed: &[usize]| {
            let mut found = Vec::new();
            for at in changed {
                for (spelling, pattern) in &spellings {
                    if let Some(seen) = pattern.find(lines[*at]) {
                        found.push(LooseLine {
                            loosens: spelling.loosens,
                            at: LineAt {
                                file: file.to_owned(),
                                line: at + 1,
                                text: lines[*at].to_owned(),
                                seen_at: lines[*at][..seen.end()].chars().count(),
                            },
                            says: lines[*at].to_owned(),
                            before: lines.get(at + 1).copied().unwrap_or_default().to_owned(),
                        });
                    }
                }
            }
            found
        };
        LooseLines {
            removed: loose(&old, &changed.removed),
            added: loose(&new, &changed.added),
        }
    }

    pub fn extend(&mut self, others: LooseLines) {
        self.added.extend(others.added);
        self.removed.extend(others.removed);
    }

    pub fn newly_loose(self) -> Vec<LooseLine> {
        let LooseLines {
            mut added,
            mut removed,
        } = self;
        added.retain(|line| {
            let was = removed.iter().position(|was| {
                (was.loosens, &was.says, &was.before) == (line.loosens, &line.says, &line.before)
            });
            was.map(|at| removed.swap_remove(at)).is_none()
        });
        added.dedup_by(|line, before| {
            line.loosens == before.loosens && line.at.is_the_line_of(&before.at)
        });
        added
    }
}

fn lines_of(source: &str) -> Vec<&str> {
    source.lines().map(str::trim).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn added(file: &str, before: &str, after: &str) -> Vec<(Loosens, usize, String)> {
        LooseLines::between(file, before, after)
            .newly_loose()
            .into_iter()
            .map(|line| (line.loosens, line.at.line, line.at.text))
            .collect()
    }

    #[test]
    fn every_spelling_is_a_pattern_that_can_be_read() {
        assert_eq!(READ.len(), SPELLINGS.len());
    }

    #[test]
    fn each_usual_spelling_is_seen_on_an_added_line() {
        use Loosens::{AllowsALint, RunsOnlyThisTest, SkipsATest};
        for (file, loosens, lines) in [
            (
                "a.test.ts",
                SkipsATest,
                &[
                    "it.skip('a', () => {})",
                    "describe.skip.each([1])('a', f)",
                    "test.todo('a')",
                    "xit('a', f)",
                    "xdescribe('a', f)",
                    "test('a', { skip: true }, f)",
                    "test.skipIf(slow)('a', f)",
                    "Deno.test({ name: 'a', ignore: true, fn })",
                    "// it.skip('a')",
                    "say(\".skip(\")",
                ][..],
            ),
            (
                "src/__tests__/a.js",
                RunsOnlyThisTest,
                &[
                    "it.only('a', f)",
                    "describe.only('a', f)",
                    "fit('a', f)",
                    "fdescribe('a', f)",
                    "test('a', { only: true }, f)",
                    "test.only.each`a`('b', f)",
                ],
            ),
            (
                "test_a.py",
                SkipsATest,
                &[
                    "@pytest.mark.skip",
                    "@pytest.mark.skipif(old, reason='x')",
                    "@mark.xfail",
                    "pytest.skip('x')",
                    "@unittest.skip('x')",
                    "@skipIf(old, 'x')",
                    "@unittest.expectedFailure",
                    "self.skipTest('x')",
                    "raise SkipTest('x')",
                ],
            ),
            ("test_a.py", RunsOnlyThisTest, &["@pytest.mark.only"]),
            ("a_test.go", SkipsATest, &["t.Skip()", "s.T().Skipf(\"x\")"]),
            (
                "ATest.java",
                SkipsATest,
                &[
                    "@Disabled(\"x\")",
                    "@org.junit.Ignore",
                    "@Test(enabled = false)",
                ],
            ),
            (
                "a.rs",
                AllowsALint,
                &[
                    "#[allow(dead_code)]",
                    "#![expect(unused)]",
                    "#[cfg_attr(test, allow(clippy::panic))]",
                ],
            ),
            (
                "a.tsx",
                AllowsALint,
                &[
                    "// eslint-disable-next-line no-console",
                    "/* eslint-disable */",
                    "// @ts-ignore",
                    "// @ts-expect-error old",
                    "// biome-ignore lint: x",
                ],
            ),
            (
                "a.py",
                AllowsALint,
                &[
                    "import os  # noqa: F401",
                    "a = b  # type: ignore[arg-type]",
                    "# pylint: disable=invalid-name",
                    "# ruff: noqa",
                ],
            ),
            ("a.go", AllowsALint, &["a() //nolint:errcheck"]),
            ("A.kt", AllowsALint, &["@Suppress(\"x\")"]),
            ("a.sh", AllowsALint, &["# shellcheck disable=SC2086"]),
            ("a.rb", AllowsALint, &["a # rubocop:disable Style/X"]),
        ] {
            for line in lines {
                assert_eq!(
                    added(file, "one\ntwo\n", &format!("one\n  {line}\ntwo\n")),
                    [(loosens, 2, (*line).to_owned())],
                    "{file}: {line}"
                );
            }
        }
    }

    #[test]
    fn what_loosens_nothing_is_not_listed() {
        for (file, line) in [
            ("a.test.ts", "it('skips', () => { model.fit(x); });"),
            ("a.test.ts", "/a/.test('b'); exit(1); profit(2);"),
            ("a.ts", "stream.skip(5);"),
            ("a.py", "rows.skip(5)"),
            ("test_a.py", "def test_a(): only(1)"),
            ("a.rs", "allow(1); fn allow() {}"),
            ("a.tsx", "/* eslint-enable */"),
            ("notes.md", "#[allow(dead_code)] it.skip("),
        ] {
            assert_eq!(added(file, "", line), [], "{file}: {line}");
        }
    }

    #[test]
    fn a_lint_added_to_a_list_that_spans_lines_is_named_by_its_own_line() {
        let list = "#![allow(\n    a,\n    clippy::b,\n    reason = \"x, y\"\n)]\nfn c() {}\n";
        for (before, after, lines) in [
            (
                list,
                list.replace("    a,\n", "    a,\n    clippy::unwrap_used,\n"),
                &[(3, "clippy::unwrap_used,")][..],
            ),
            (
                list,
                list.replace("    a,\n", "    clippy::unwrap_used,\n    a,\n"),
                &[(2, "clippy::unwrap_used,")],
            ),
            (list, list.replace("x, y", "z, w"), &[]),
            (list, list.replace("    a,\n", ""), &[]),
            (
                list,
                String::from("#![allow(a, clippy::b)]\nfn c() {}\n"),
                &[],
            ),
            (
                "#![allow(a, b)]\nfn c() {}\n",
                String::from("#![allow(\n    a,\n    b,\n    d\n)]\nfn c() {}\n"),
                &[(4, "d")],
            ),
            (
                "#![deny(\n    a,\n    b\n)]\n",
                String::from("#![allow(\n    a,\n    b\n)]\n"),
                &[(2, "a,"), (3, "b")],
            ),
            (
                "#![cfg_attr(\n    test,\n    allow(a)\n)]\n",
                String::from("#![cfg_attr(\n    all(),\n    allow(a)\n)]\n"),
                &[(3, "allow(a)")],
            ),
            (
                "fn c() {}\n",
                String::from("#[allow(a, b)]\n#[inline]\nfn c() {}\n"),
                &[(1, "#[allow(a, b)]")],
            ),
            (
                "#[allow(a)]\n#[allow(b)]\nfn c() {}\n",
                String::from("#[allow(a, b)]\nfn c() {}\n"),
                &[],
            ),
            ("fn c() {}\n", String::from("fn c() {}\n#![allow("), &[]),
        ] {
            let wanted: Vec<_> = lines
                .iter()
                .map(|(line, text)| (Loosens::AllowsALint, *line, (*text).to_owned()))
                .collect();
            assert_eq!(added("a.rs", before, &after), wanted, "{after}");
        }
    }

    #[test]
    fn a_rust_comment_or_string_that_holds_an_attribute_allows_no_lint() {
        for line in ["// #[allow(a)]", "say(\"#[allow(a)]\");", "#[deny(a)]"] {
            assert_eq!(added("a.rs", "", line), [], "{line}");
        }
    }

    #[test]
    fn a_line_that_was_there_or_only_moved_is_not_new() {
        let before = "a\n#[allow(x)]\nfn b() {}\nc\n";
        for after in [
            "a\nmore\n#[allow(x)]\nfn b(c: u8) {}\nc\n",
            "mod m {\n    a\n    #[allow(x)]\n    fn b() {}\n}\n",
            "a\nc\n#[allow(x)]\nfn b() {}\n",
            "a\nc\n",
        ] {
            assert_eq!(added("a.rs", before, after), [], "{after}");
        }
        let elsewhere = "a\nfn b() {}\nc\n#[allow(x)]\nfn d() {}\n";
        assert_eq!(
            added("a.rs", before, elsewhere),
            [(Loosens::AllowsALint, 4, String::from("#[allow(x)]"))]
        );
        let mut both = LooseLines::between("a.rs", before, "a\nc\n");
        both.extend(LooseLines::between("b.rs", "", before));
        assert_eq!(both.newly_loose(), []);
    }
}
