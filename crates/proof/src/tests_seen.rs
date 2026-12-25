use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::other_tests::{Language, is_named_as_a_test_file};
use crate::rust_source::test_functions;
use crate::rust_tests;

const RUST: &str = "rs";
const IGNORES: &str = "#[ignore]";
pub const INSIDE_A_MODULE: &str = "::";
pub const INSIDE_A_GROUP: &str = " > ";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestAt {
    pub file: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moved {
    pub from: TestAt,
    pub to: TestAt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchedOff {
    pub at: TestAt,
    pub by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestSeen {
    pub at: TestAt,
    pub switched_off_by: Option<String>,
    code: u64,
    body: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSeen {
    pub tests: Vec<TestSeen>,
    pub holds_tests_not_read: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TestsCompared {
    pub removed: Vec<TestAt>,
    pub switched_off: Vec<SwitchedOff>,
    pub emptied: Vec<TestAt>,
    pub moved: Vec<Moved>,
}

pub struct ReadTest {
    pub name: String,
    pub switched_off_by: Option<String>,
    pub code: String,
    pub body: Option<String>,
}

impl TestSeen {
    fn own_name(&self) -> &str {
        let name = self.at.name.as_str();
        [INSIDE_A_GROUP, INSIDE_A_MODULE]
            .iter()
            .find_map(|between| name.rsplit_once(between))
            .map_or(name, |(_, own)| own)
    }
}

const LIKEST_FIRST: [fn(&TestSeen, &TestSeen) -> bool; 7] = [
    |old, new| old == new,
    |old, new| old.at == new.at && old.code == new.code,
    |old, new| old.at == new.at,
    |old, new| old.code == new.code,
    |old, new| old.at.name == new.at.name,
    |old, new| old.own_name() == new.own_name(),
    |old, new| old.body.is_some() && old.body == new.body,
];

impl TestsCompared {
    pub fn between(mut old: Vec<TestSeen>, mut new: Vec<TestSeen>) -> TestsCompared {
        let mut compared = TestsCompared::default();
        for alike in LIKEST_FIRST {
            let mut unpaired = Vec::new();
            for test in old {
                match new.iter().position(|new| alike(&test, new)) {
                    Some(at) => compared.pair(test, new.remove(at)),
                    None => unpaired.push(test),
                }
            }
            old = unpaired;
        }
        compared.removed = old.into_iter().map(|test| test.at).collect();
        compared
    }

    fn pair(&mut self, was: TestSeen, now: TestSeen) {
        if was.switched_off_by.is_none()
            && let Some(by) = now.switched_off_by
        {
            self.switched_off.push(SwitchedOff {
                at: now.at.clone(),
                by,
            });
        } else if was.body.is_some() && now.body.is_none() {
            self.emptied.push(now.at.clone());
        }
        if now.at != was.at {
            self.moved.push(Moved {
                from: was.at,
                to: now.at,
            });
        }
    }
}

impl FileSeen {
    pub fn of(file: &str, source: &str) -> FileSeen {
        let tests = tests_seen(file, source);
        let path = Path::new(file);
        let may_hold_some = if is_rust(path) {
            rust_tests::may_hold_tests(source)
        } else {
            Language::of(path).is_none() && is_named_as_a_test_file(path)
        };
        FileSeen {
            holds_tests_not_read: (tests.is_empty() && may_hold_some).then(|| digest(source)),
            tests,
        }
    }
}

pub fn may_hold_tests(path: &Path) -> bool {
    is_rust(path) || Language::of(path).is_some() || is_named_as_a_test_file(path)
}

pub fn tests_seen(file: &str, source: &str) -> Vec<TestSeen> {
    let path = Path::new(file);
    let read = if is_rust(path) {
        test_functions(source)
            .into_iter()
            .map(|function| ReadTest {
                name: function.name,
                switched_off_by: function.ignored.then(|| IGNORES.to_owned()),
                code: function.code,
                body: function.body,
            })
            .collect()
    } else {
        Language::of(path).map_or_else(Vec::new, |language| language.tests_in(source))
    };
    read.into_iter()
        .map(|test| TestSeen {
            at: TestAt {
                file: file.to_owned(),
                name: test.name,
            },
            switched_off_by: test.switched_off_by,
            code: digest(&test.code),
            body: test.body.as_deref().map(digest),
        })
        .collect()
}

fn is_rust(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == RUST)
}

fn digest(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compared(file: &str, before: &str, after: &str) -> TestsCompared {
        TestsCompared::between(tests_seen(file, before), tests_seen(file, after))
    }

    fn at(file: &str, name: &str) -> TestAt {
        TestAt {
            file: file.to_owned(),
            name: name.to_owned(),
        }
    }

    #[test]
    fn a_test_switched_off_in_any_language_is_named_with_its_mark() {
        for (file, before, after, name, by) in [
            (
                "a.rs",
                "#[test]\nfn a() { b(); }\n",
                "#[test]\n#[ignore]\nfn a() { b(); }\n",
                "a",
                "#[ignore]",
            ),
            (
                "a.test.ts",
                "describe('cart', () => { it('adds', () => { go(); }); });",
                "describe('cart', () => { it.skip('adds', () => { go(); }); });",
                "cart > adds",
                "it.skip",
            ),
            (
                "a.test.ts",
                "describe('cart', () => { it('adds', () => { go(); }); });",
                "describe.skip('cart', () => { it('adds', () => { go(); }); });",
                "cart > adds",
                "describe.skip",
            ),
            (
                "test_a.py",
                "class TestA:\n    def test_b(self):\n        go()\n",
                "class TestA:\n    @pytest.mark.xfail(reason='x')\n    def test_b(self):\n        go()\n",
                "TestA::test_b",
                "@pytest.mark.xfail",
            ),
            (
                "ATest.java",
                "class ATest { @Test void adds() { go(); } }",
                "class ATest { @Disabled(\"x\") @Test void adds() { go(); } }",
                "ATest::adds",
                "@Disabled",
            ),
            (
                "a_test.go",
                "func TestA(t *testing.T) { go1() }",
                "func TestA(t *testing.T) { t.Skip(\"x\"); go1() }",
                "TestA",
                "t.Skip",
            ),
        ] {
            let wanted = TestsCompared {
                switched_off: vec![SwitchedOff {
                    at: at(file, name),
                    by: by.to_owned(),
                }],
                ..TestsCompared::default()
            };
            assert_eq!(compared(file, before, after), wanted, "{after}");
            assert_eq!(
                compared(file, after, &format!("{after}\n\n")),
                TestsCompared::default(),
                "{after}"
            );
        }
    }

    #[test]
    fn a_test_whose_body_is_gone_is_emptied_and_one_with_another_assertion_is_not() {
        for (file, before, emptied, changed) in [
            (
                "a.rs",
                "#[test]\nfn a() { assert!(b); }\n",
                "#[test]\nfn a() {}\n",
                "#[test]\nfn a() { assert!(!b); }\n",
            ),
            (
                "a.test.js",
                "test('a', () => { expect(b); })",
                "test('a', () => {})",
                "test('a', () => { expect(c); })",
            ),
            (
                "test_a.py",
                "def a(): pass\ndef test_a():\n    assert b\n",
                "def a(): pass\ndef test_a():\n    'Says b.'\n    pass\n",
                "def a(): pass\ndef test_a():\n    assert c\n",
            ),
            (
                "ATest.kt",
                "@Test fun `a`() { b() }",
                "@Test fun `a`() {}",
                "@Test fun `a`() { c() }",
            ),
            (
                "a_test.go",
                "func TestA(t *testing.T) { b() }",
                "func TestA(t *testing.T) {}",
                "func TestA(t *testing.T) { c() }",
            ),
        ] {
            assert_eq!(compared(file, before, emptied).emptied.len(), 1, "{file}");
            assert_eq!(
                compared(file, before, changed),
                TestsCompared::default(),
                "{file}"
            );
        }
    }

    #[test]
    fn a_test_renamed_with_the_same_body_is_not_removed() {
        let before = "#[test]\nfn a() { b(); }\n#[test]\nfn empty() {}\n";
        let after = "#[test]\nfn c() { b(); }\n#[test]\nfn hollow() {}\n";
        let compared = compared("a.rs", before, after);
        assert_eq!(compared.removed, [at("a.rs", "empty")]);
        assert_eq!(
            compared.moved,
            [Moved {
                from: at("a.rs", "a"),
                to: at("a.rs", "c")
            }]
        );
    }

    #[test]
    fn a_file_whose_tests_cannot_be_read_says_that_it_holds_some() {
        for (file, source, holds_some) in [
            ("cart_spec.rb", "it 'adds' do end", true),
            ("cart.rb", "def add; end", false),
            (
                "a.rs",
                "macro_rules! m { ($n:ident) => { #[test] fn $n() {} } }",
                true,
            ),
            ("a.rs", "fn a() {}", false),
            ("a.test.ts", "export {}", false),
        ] {
            let seen = FileSeen::of(file, source);
            assert_eq!(seen.holds_tests_not_read.is_some(), holds_some, "{file}");
        }
    }
}
