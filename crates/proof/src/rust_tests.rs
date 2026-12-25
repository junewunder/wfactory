use std::ops::{Range, RangeInclusive};

use anyhow::{Context, bail, ensure};
use proc_macro2::{Delimiter, Span, TokenStream, TokenTree};
use syn::parse::{Parse, ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::{AttrStyle, Attribute, Item, ItemFn, ItemMacro, ItemMod, LitBool, Meta, Token};

const TESTED_ONCE: &str = "test";
const TESTED_BY_CASE: [&str; 2] = ["rstest", "test_case"];
const MARKS_A_TEST: [&str; 4] = ["test]", "test(", "rstest", "test_case"];

pub struct RustTests<'a> {
    text: &'a str,
    pub tests: Vec<Test>,
    pub macros_with_tests: Vec<MacroWithTests>,
    pub trailing_module: Option<usize>,
    modules: Vec<Module>,
}

struct Module {
    name: String,
    at: Range<usize>,
    inline: bool,
    built: Built,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Built {
    OnlyInTests,
    NeverInTests,
    Always,
}

enum Condition {
    InTests,
    Always(bool),
    Not(Vec<Condition>),
    All(Vec<Condition>),
    Any(Vec<Condition>),
    Unknown,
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

pub struct MacroWithTests {
    pub name: String,
    at: Range<usize>,
}

struct ItemMacroFound {
    shown: MacroWithTests,
    called: String,
    defines: Option<String>,
    marks_a_test: bool,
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
        let mut macros = Vec::new();
        collect(&file.items, "", &mut tests, &mut modules, &mut macros);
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
            macros_with_tests: with_tests(macros),
            trailing_module,
            modules,
        })
    }

    pub fn text_of(&self, test: &Test) -> &'a str {
        self.text.get(test.at.clone()).unwrap_or_default()
    }

    pub fn text_of_macro(&self, found: &MacroWithTests) -> &'a str {
        self.text.get(found.at.clone()).unwrap_or_default()
    }

    pub fn line_of_macro(&self, found: &MacroWithTests) -> usize {
        self.line_at(found.at.start)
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
                Built::NeverInTests => {}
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

fn collect(
    items: &[Item],
    inside: &str,
    tests: &mut Vec<Test>,
    modules: &mut Vec<Module>,
    macros: &mut Vec<ItemMacroFound>,
) {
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
                    collect(items, &within, tests, modules, macros);
                }
            }
            Item::Macro(item) => macros.extend(item_macro(item, inside)),
            _ => {}
        }
    }
}

fn item_macro(item: &ItemMacro, inside: &str) -> Option<ItemMacroFound> {
    let path = &item.mac.path;
    let called = path.segments.last()?.ident.to_string();
    let defines = item.ident.as_ref().map(ToString::to_string);
    let first = path.segments.first()?.ident.span();
    let from = start(&item.attrs).unwrap_or_else(|| first.byte_range().start);
    let end = item.mac.delimiter.span().close().byte_range().end;
    Some(ItemMacroFound {
        shown: MacroWithTests {
            name: match &defines {
                Some(defined) => format!("{inside}{called}! {defined}"),
                None => format!("{inside}{called}!"),
            },
            at: from..end,
        },
        called,
        defines,
        marks_a_test: marks_a_test(item.mac.tokens.clone()),
    })
}

fn with_tests(macros: Vec<ItemMacroFound>) -> Vec<MacroWithTests> {
    let make_tests: Vec<String> = macros
        .iter()
        .filter(|found| found.marks_a_test)
        .filter_map(|found| found.defines.clone())
        .collect();
    macros
        .into_iter()
        .filter(|found| found.marks_a_test || make_tests.contains(&found.called))
        .map(|found| found.shown)
        .collect()
}

fn marks_a_test(tokens: TokenStream) -> bool {
    let mut after_pound = false;
    for token in tokens {
        if let TokenTree::Group(group) = &token
            && (after_pound
                && group.delimiter() == Delimiter::Bracket
                && names_a_test(group.stream())
                || marks_a_test(group.stream()))
        {
            return true;
        }
        after_pound = matches!(&token, TokenTree::Punct(punct) if punct.as_char() == '#');
    }
    false
}

fn names_a_test(attribute: TokenStream) -> bool {
    attribute
        .into_iter()
        .map_while(|token| match token {
            TokenTree::Ident(name) => Some(Some(name.to_string())),
            TokenTree::Punct(punct) if punct.as_char() == ':' => Some(None),
            _ => None,
        })
        .flatten()
        .last()
        .is_some_and(|name| name == TESTED_ONCE || TESTED_BY_CASE.contains(&name.as_str()))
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

pub fn build_only_in_tests(attributes: &str) -> bool {
    Attribute::parse_outer
        .parse_str(attributes)
        .is_ok_and(|attributes| built_under(&attributes) == Built::OnlyInTests)
}

fn built(module: &ItemMod) -> Built {
    built_under(&module.attrs)
}

fn built_under(attributes: &[Attribute]) -> Built {
    let conditions: Vec<Condition> = attributes
        .iter()
        .filter(|attribute| {
            matches!(attribute.style, AttrStyle::Outer) && attribute.path().is_ident("cfg")
        })
        .filter_map(|attribute| attribute.parse_args_with(Condition::list).ok())
        .flatten()
        .collect();
    let can_be_built = |in_tests: bool| {
        conditions
            .iter()
            .all(|condition| condition.can_be(true, in_tests))
    };
    match (can_be_built(true), can_be_built(false)) {
        (true, true) => Built::Always,
        (true, false) => Built::OnlyInTests,
        (false, _) => Built::NeverInTests,
    }
}

impl Parse for Condition {
    fn parse(input: ParseStream<'_>) -> syn::Result<Condition> {
        if input.peek(LitBool) {
            return Ok(Condition::Always(input.parse::<LitBool>()?.value));
        }
        let condition: Meta = input.parse()?;
        let Meta::List(list) = &condition else {
            return Ok(match condition {
                Meta::Path(name) if name.is_ident(TESTED_ONCE) => Condition::InTests,
                _ => Condition::Unknown,
            });
        };
        let inner = || list.parse_args_with(Condition::list);
        Ok(if list.path.is_ident("not") {
            Condition::Not(inner()?)
        } else if list.path.is_ident("all") {
            Condition::All(inner()?)
        } else if list.path.is_ident("any") {
            Condition::Any(inner()?)
        } else {
            Condition::Unknown
        })
    }
}

impl Condition {
    fn list(input: ParseStream<'_>) -> syn::Result<Vec<Condition>> {
        Ok(Punctuated::<Condition, Token![,]>::parse_terminated(input)?
            .into_iter()
            .collect())
    }

    fn can_be(&self, value: bool, in_tests: bool) -> bool {
        let can_be = |inner: &Condition| inner.can_be(value, in_tests);
        match self {
            Condition::InTests => value == in_tests,
            Condition::Always(holds) => value == *holds,
            Condition::Not(inner) => inner.iter().all(|inner| inner.can_be(!value, in_tests)),
            Condition::All(inner) if value => inner.iter().all(can_be),
            Condition::All(inner) => inner.iter().any(can_be),
            Condition::Any(inner) if value => inner.iter().any(can_be),
            Condition::Any(inner) => inner.iter().all(can_be),
            Condition::Unknown => true,
        }
    }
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
    fn a_macro_holds_tests_when_it_marks_one_or_calls_a_macro_of_the_file_that_does() {
        let text = "macro_rules! cases { ($name:ident) => { #[test] fn $name() {} }; }\nmacro_rules! plain { () => { [test] }; }\nplain!();\ncases!(one);\nmod tests {\n    #[cfg(unix)]\n    proptest! {\n        #[test]\n        fn two(x in 0..9) {}\n    }\n    cfg_if! { if #[cfg(test)] { mod deep { #[tokio::test(flavor = \"x\")] async fn three() {} } } }\n    thread_local! { static LATEST: u8 = \"#[test]\"; }\n}\n";
        let read = RustTests::read(text).unwrap();
        let names: Vec<&str> = read
            .macros_with_tests
            .iter()
            .map(|found| found.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "macro_rules! cases",
                "cases!",
                "tests::proptest!",
                "tests::cfg_if!"
            ]
        );
        let proptest = &read.macros_with_tests[2];
        assert!(read.text_of_macro(proptest).starts_with("#[cfg(unix)]"));
        assert!(read.text_of_macro(proptest).ends_with("{}\n    }"));
        assert_eq!(read.line_of_macro(proptest), 6);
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
    fn a_module_is_a_test_module_only_when_its_condition_never_holds_outside_tests() {
        for (attributes, wanted) in [
            ("#[cfg(test)]", Built::OnlyInTests),
            ("#[cfg(all(test, not(loom)))]", Built::OnlyInTests),
            ("#[cfg(all(not(windows), test,))]", Built::OnlyInTests),
            ("#[cfg(not(not(test)))]", Built::OnlyInTests),
            ("#[cfg(not(any(not(test), miri)))]", Built::OnlyInTests),
            ("#[cfg(any(all(test, unix), false))]", Built::OnlyInTests),
            ("#[cfg(not(loom))]\n#[cfg(test)]", Built::OnlyInTests),
            ("#[cfg(test,)]", Built::OnlyInTests),
            ("#[cfg(not(test))]", Built::NeverInTests),
            ("#[cfg(not(test,))]", Built::NeverInTests),
            ("#[cfg(not(any(test, loom)))]", Built::NeverInTests),
            ("#[cfg(all(unix, not(test)))]", Built::NeverInTests),
            ("#[cfg(test)]\n#[cfg(not(test))]", Built::NeverInTests),
            ("#[cfg(false)]", Built::NeverInTests),
            ("#[cfg(any())]", Built::NeverInTests),
            ("", Built::Always),
            ("#[cfg(true)]", Built::Always),
            ("#[cfg(feature = \"test\")]", Built::Always),
            ("#[cfg(feature = \"test-util\")]", Built::Always),
            ("#[cfg(not(feature = \"test\"))]", Built::Always),
            ("#[cfg(any(test, feature = \"test-util\"))]", Built::Always),
            ("#[cfg(not(all(test, loom)))]", Built::Always),
            ("#[cfg(not(target(test)))]", Built::Always),
        ] {
            let module = syn::parse_str(&format!("{attributes}\nmod one {{}}")).unwrap();
            assert_eq!(built(&module), wanted, "{attributes}");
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
