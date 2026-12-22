use std::ops::{Range, RangeInclusive};

use anyhow::{Context, ensure};
use proc_macro2::Span;
use syn::{Attribute, Item, ItemFn, ItemMod};

const TESTED_ONCE: &str = "test";
const TESTED_BY_CASE: [&str; 2] = ["rstest", "test_case"];
const MARKS_A_TEST: [&str; 4] = ["test]", "test(", "rstest", "test_case"];

pub struct RustTests<'a> {
    text: &'a str,
    pub tests: Vec<Test>,
    pub trailing_module: Option<usize>,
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
        collect(&file.items, "", &mut tests);
        let trailing_module = file
            .items
            .iter()
            .rev()
            .map_while(|item| match item {
                Item::Mod(module) if only_in_tests(module) => start(&module.attrs),
                _ => None,
            })
            .last();
        Ok(RustTests {
            text,
            tests,
            trailing_module,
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

    pub fn with_trailing_of(&self, other: &RustTests<'_>) -> Option<String> {
        let trailing = other.trailing_text()?;
        Some(match self.trailing_module {
            Some(start) => format!("{}{trailing}", self.text.get(..start)?),
            None => format!("{}\n{trailing}", self.text),
        })
    }
}

pub fn may_hold_tests(text: &str) -> bool {
    MARKS_A_TEST.iter().any(|mark| text.contains(mark))
}

fn collect(items: &[Item], inside: &str, tests: &mut Vec<Test>) {
    for item in items {
        match item {
            Item::Fn(function) => tests.extend(test(function, inside)),
            Item::Mod(ItemMod {
                ident,
                content: Some((_, items)),
                ..
            }) => collect(items, &format!("{inside}{ident}::"), tests),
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

fn only_in_tests(module: &ItemMod) -> bool {
    module.attrs.iter().any(|attribute| {
        let Ok(list) = attribute.meta.require_list() else {
            return false;
        };
        let condition = list.tokens.to_string();
        let says = |wanted: &str| {
            condition
                .split(|letter: char| !letter.is_alphanumeric() && letter != '_')
                .any(|word| word == wanted)
        };
        attribute.path().is_ident("cfg") && says("test") && !says("not")
    })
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
            assert_eq!(candidate.with_trailing_of(&base).as_deref(), Some(after));
        }
    }
}
