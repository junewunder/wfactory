use std::ops::{Range, RangeInclusive};

use anyhow::{Context, bail, ensure};
use proc_macro2::Span;
use syn::{AttrStyle, Attribute, Item, ItemFn, ItemMod};

const TESTED_ONCE: &str = "test";
const TESTED_BY_CASE: [&str; 2] = ["rstest", "test_case"];
const MARKS_A_TEST: [&str; 4] = ["test]", "test(", "rstest", "test_case"];

pub struct RustTests<'a> {
    text: &'a str,
    pub tests: Vec<Test>,
    pub trailing_module: Option<usize>,
    modules: Vec<Module>,
}

struct Module {
    name: String,
    at: Range<usize>,
    inline: bool,
    built: Built,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Built {
    OnlyInTests,
    OnlyOutsideTests,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleBody {
    Inline,
    InItsOwnFile,
}

pub struct Test {
    pub name: String,
    pub by_case: bool,
    at: Range<usize>,
}

impl<'a> RustTests<'a> {
    pub fn read(text: &'a str) -> anyhow::Result<RustTests<'a>> {
        ensure!(
            !text.starts_with('\u{feff}'),
            "it starts with a byte order mark: save it without one"
        );
        let file: syn::File = syn::parse_str(text).context("it does not parse as Rust")?;
        let mut tests = Vec::new();
        let mut modules = Vec::new();
        collect(&file.items, "", &mut tests, &mut modules);
        let trailing_module = file
            .items
            .iter()
            .rev()
            .map_while(|item| match item {
                Item::Mod(module) if built(module) == Built::OnlyInTests => start(&module.attrs),
                _ => None,
            })
            .last();
        Ok(RustTests {
            text,
            tests,
            trailing_module,
            modules,
        })
    }

    pub fn text_of(&self, test: &Test) -> &'a str {
        self.text.get(test.at.clone()).unwrap_or_default()
    }

    pub fn trailing_text(&self) -> Option<&'a str> {
        self.trailing_module
            .and_then(|start| self.text.get(start..))
    }

    pub fn is_trailing(&self, test: &Test) -> bool {
        self.trailing_module
            .is_some_and(|start| test.at.start >= start)
    }

    pub fn lines_of(&self, test: &Test) -> RangeInclusive<usize> {
        self.line_at(test.at.start)..=self.line_at(test.at.end.saturating_sub(1))
    }

    pub fn line_at(&self, offset: usize) -> usize {
        1 + self
            .text
            .bytes()
            .take(offset)
            .filter(|byte| *byte == b'\n')
            .count()
    }

    pub fn body_of_module(&self, name: &str) -> Option<ModuleBody> {
        let mut found = self.modules.iter().filter(|module| module.name == name);
        let first = found.next()?;
        Some(if first.inline && found.all(|module| module.inline) {
            ModuleBody::Inline
        } else {
            ModuleBody::InItsOwnFile
        })
    }

    pub fn with_trailing_of(&self, other: &RustTests<'_>) -> anyhow::Result<Option<String>> {
        let (Some(trailing), Some(trailing_from)) = (other.trailing_text(), other.trailing_module)
        else {
            return Ok(None);
        };
        let comes_back = |name: &str| {
            other.modules.iter().any(|module| {
                module.at.start >= trailing_from && module.is_top_level() && module.name == name
            })
        };
        let kept_to = self.trailing_module.unwrap_or(self.text.len());
        let mut text = String::new();
        let mut from = 0;
        for module in &self.modules {
            if module.at.start >= kept_to || !comes_back(&module.name) {
                continue;
            }
            match module.built {
                Built::OnlyOutsideTests => {}
                Built::Always => bail!(
                    "the candidate has a module {} that is not only built in tests, so the old one of that name cannot be put beside it",
                    module.name
                ),
                Built::OnlyInTests => {
                    text += self.text.get(from..module.at.start).unwrap_or_default();
                    let taken = self.text.get(module.at.clone()).unwrap_or_default();
                    text += &"\n".repeat(taken.matches('\n').count());
                    from = module.at.end;
                }
            }
        }
        text += self.text.get(from..kept_to).unwrap_or_default();
        if self.trailing_module.is_none() {
            text.push('\n');
        }
        Ok(Some(text + trailing))
    }
}

impl Module {
    fn is_top_level(&self) -> bool {
        !self.name.contains("::")
    }
}

pub fn may_hold_tests(text: &str) -> bool {
    MARKS_A_TEST.iter().any(|mark| text.contains(mark))
}

fn collect(items: &[Item], inside: &str, tests: &mut Vec<Test>, modules: &mut Vec<Module>) {
    for item in items {
        match item {
            Item::Fn(function) => tests.extend(test(function, inside)),
            Item::Mod(module) => {
                let name = format!("{inside}{}", module.ident);
                let within = format!("{name}::");
                let end = match (&module.content, &module.semi) {
                    (Some((brace, _)), _) => brace.span.close(),
                    (None, Some(semicolon)) => semicolon.span,
                    (None, None) => module.ident.span(),
                };
                modules.push(Module {
                    name,
                    at: start(&module.attrs)
                        .unwrap_or_else(|| module.ident.span().byte_range().start)
                        ..end.byte_range().end,
                    inline: module.content.is_some(),
                    built: built(module),
                });
                if let Some((_, items)) = &module.content {
                    collect(items, &within, tests, modules);
                }
            }
            _ => {}
        }
    }
}

fn test(function: &ItemFn, inside: &str) -> Option<Test> {
    let marked = |wanted: &dyn Fn(&str) -> bool| {
        function.attrs.iter().any(|attribute| {
            attribute
                .path()
                .segments
                .last()
                .is_some_and(|last| wanted(&last.ident.to_string()))
        })
    };
    let by_case = marked(&|name| TESTED_BY_CASE.contains(&name));
    if !by_case && !marked(&|name| name == TESTED_ONCE) {
        return None;
    }
    let end = function.block.brace_token.span.close().byte_range().end;
    Some(Test {
        name: format!("{inside}{}", function.sig.ident),
        by_case,
        at: start(&function.attrs)?..end,
    })
}

fn start(attributes: &[Attribute]) -> Option<usize> {
    attributes.first().map(|first| {
        let pound: Span = first.pound_token.span;
        pound.byte_range().start
    })
}

fn built(module: &ItemMod) -> Built {
    module
        .attrs
        .iter()
        .filter(|attribute| {
            matches!(attribute.style, AttrStyle::Outer) && attribute.path().is_ident("cfg")
        })
        .find_map(|attribute| {
            let condition = attribute.meta.require_list().ok()?.tokens.to_string();
            let says = |wanted: &str| {
                condition
                    .split(|letter: char| !letter.is_alphanumeric() && letter != '_')
                    .any(|word| word == wanted)
            };
            says("test").then(|| {
                if says("not") {
                    Built::OnlyOutsideTests
                } else {
                    Built::OnlyInTests
                }
            })
        })
        .unwrap_or(Built::Always)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_is_named_by_its_modules_and_keeps_its_attributes() {
        let text = "fn é() {}\n#[cfg(test)]\nmod tests {\n    fn helper() {}\n    mod deep {\n        #[test]\n        #[ignore]\n        fn one() {\n            é();\n        }\n    }\n    #[tokio::test]\n    async fn two() {}\n    #[rstest]\n    fn three() {}\n}\n";
        let read = RustTests::read(text).unwrap();
        let names: Vec<&str> = read.tests.iter().map(|test| test.name.as_str()).collect();
        assert_eq!(names, ["tests::deep::one", "tests::two", "tests::three"]);
        assert!(read.text_of(&read.tests[0]).starts_with("#[test]\n"));
        assert!(read.text_of(&read.tests[0]).ends_with("é();\n        }"));
        assert_eq!(read.lines_of(&read.tests[0]), 6..=10);
        assert!(read.tests[2].by_case);
    }

    #[test]
    fn only_the_test_modules_that_end_a_file_are_trailing() {
        let ends = "#[cfg(test)]\nmod early {}\nfn code() {}\n#[cfg(all(test, unix))]\nmod a;\n#[cfg(test)]\nmod b {}\n";
        assert_eq!(
            RustTests::read(ends).unwrap().trailing_text(),
            Some("#[cfg(all(test, unix))]\nmod a;\n#[cfg(test)]\nmod b {}\n")
        );
        for none in [
            "#[cfg(test)]\nmod tests {}\nfn code() {}\n",
            "#[cfg(not(test))]\nmod real {}\n",
        ] {
            assert!(RustTests::read(none).unwrap().trailing_text().is_none());
        }
    }

    #[test]
    fn a_trailing_module_replaces_the_one_there_or_is_added() {
        let base = RustTests::read("fn old() {}\n#[cfg(test)]\nmod tests { fn old() {} }\n");
        let base = base.unwrap();
        let after = "fn new() {}\n\n#[cfg(test)]\nmod tests { fn old() {} }\n";
        for candidate in [
            "fn new() {}\n\n#[cfg(test)]\nmod tests;\n#[cfg(test)]\nmod more {}\n",
            "fn new() {}\n",
        ] {
            let candidate = RustTests::read(candidate).unwrap();
            let text = candidate.with_trailing_of(&base).unwrap();
            assert_eq!(text.as_deref(), Some(after));
        }
    }

    #[test]
    fn a_trailing_module_never_stands_beside_another_of_its_name() {
        let base = "#[cfg(test)]\nmod a { fn old() {} }\n#[cfg(test)]\nmod b { fn old() {} }\n";
        let read = RustTests::read(base).unwrap();
        for (candidate, kept) in [
            (
                "#[cfg(test)]\nmod a {\n}\nfn more() {}\n",
                "\n\n\nfn more() {}\n\n",
            ),
            (
                "#[cfg(test)]\nmod a;\nfn more() {}\n#[cfg(test)]\nmod b {}\n",
                "\n\nfn more() {}\n",
            ),
            (
                "#[cfg(not(test))]\nmod a;\nfn more() {}\n",
                "#[cfg(not(test))]\nmod a;\nfn more() {}\n\n",
            ),
        ] {
            let candidate = RustTests::read(candidate).unwrap();
            assert_eq!(
                candidate.with_trailing_of(&read).unwrap(),
                Some(format!("{kept}{base}"))
            );
        }
        for candidate in ["mod a {}\n", "mod b {\n    #![cfg(test)]\n}\n"] {
            let candidate = RustTests::read(candidate).unwrap();
            assert!(candidate.with_trailing_of(&read).is_err());
        }
    }
}
