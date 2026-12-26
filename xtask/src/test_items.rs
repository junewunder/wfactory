use std::ops::Range;

use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, strip_shebang, tokenize};

const STARTS_AN_ITEM: [&str; 11] = [
    "const", "enum", "extern", "fn", "impl", "mod", "static", "struct", "trait", "type", "use",
];

const BEFORE_AN_ITEM: [&str; 9] = [
    "pub", "(", "crate", "in", "self", "super", ")", "async", "unsafe",
];

const COMES_BEFORE_A_LIST_ENTRY: [&str; 4] = [",", "(", "[", "<"];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Regions {
    pub attributes: Vec<Range<usize>>,
    pub tests: Vec<Range<usize>>,
}

pub struct Word<'source> {
    pub text: &'source str,
    at: Range<usize>,
}

impl Word<'_> {
    pub fn starts_in(&self, region: &Range<usize>) -> bool {
        region.contains(&self.at.start)
    }

    pub fn start(&self) -> usize {
        self.at.start
    }

    pub fn line_in(&self, source: &str) -> usize {
        source[..self.at.start].matches('\n').count() + 1
    }
}

pub fn words(source: &str) -> Vec<Word<'_>> {
    let mut offset = strip_shebang(source).unwrap_or(0);
    let mut words = Vec::new();
    for token in tokenize(&source[offset..], FrontmatterAllowed::Yes) {
        let at = offset..offset + token.len as usize;
        offset = at.end;
        if !matches!(
            token.kind,
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) {
            words.push(Word {
                text: &source[at.clone()],
                at,
            });
        }
    }
    words
}

pub fn attribute_end(words: &[Word], start: usize) -> Option<usize> {
    let is = |at: usize, text: &str| words.get(at).is_some_and(|word| word.text == text);
    if !is(start, "#") {
        return None;
    }
    let opens = start + 1 + usize::from(is(start + 1, "!"));
    if !is(opens, "[") {
        return None;
    }
    let mut depth = 0usize;
    for (at, word) in words.iter().enumerate().skip(opens) {
        match word.text {
            "[" => depth += 1,
            "]" => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(at + 1);
        }
    }
    None
}

fn compiles_only_in_tests(attribute: &[Word]) -> bool {
    let holds = |text: &str| attribute.iter().any(|word| word.text == text);
    let is_outer_cfg = attribute.get(2).is_some_and(|word| word.text == "cfg");
    is_outer_cfg && holds("test") && !holds("not") && !holds("any")
}

fn starts_an_item(words: &[Word]) -> bool {
    words
        .iter()
        .find(|word| !BEFORE_AN_ITEM.contains(&word.text))
        .is_some_and(|word| STARTS_AN_ITEM.contains(&word.text))
}

pub fn end_of_configured(words: &[Word], start: usize, before: &str) -> usize {
    let ends_at_comma =
        COMES_BEFORE_A_LIST_ENTRY.contains(&before) || !starts_an_item(&words[start..]);
    let mut depth = 0usize;
    for (at, word) in words.iter().enumerate().skip(start) {
        match word.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" if depth == 0 => return at,
            ")" | "]" => depth -= 1,
            "}" => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            ";" if depth == 0 => return at + 1,
            "," if depth == 0 && ends_at_comma => return at,
            _ => {}
        }
    }
    words.len()
}

pub fn regions(source: &str) -> Regions {
    let words = words(source);
    let span = |from: usize, to: usize| words[from].at.start..words[to - 1].at.end;
    let mut found = Regions::default();
    let mut before = "";
    let mut at = 0;
    while at < words.len() {
        let Some(mut end) = attribute_end(&words, at) else {
            before = words[at].text;
            at += 1;
            continue;
        };
        found.attributes.push(span(at, end));
        if compiles_only_in_tests(&words[at..end]) {
            while let Some(next) = attribute_end(&words, end) {
                end = next;
            }
            end = end_of_configured(&words, end, before);
            found.tests.push(span(at, end));
            before = words[end - 1].text;
        }
        at = end;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::regions;

    fn left_after_tests(source: &str) -> String {
        let mut left = String::from(source);
        for test in regions(source).tests.into_iter().rev() {
            left.replace_range(test, "");
        }
        left.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_test_item_ends_where_it_closes_and_the_code_after_it_is_no_test() {
        for item in [
            "mod tests;",
            "pub(crate) mod tests;",
            "pub(crate) mod tests { const A: &str = \"}\"; fn a() { b(); } }",
            "#[allow(unused)] fn seam<A, B>(a: [u8; 2]) -> A { if a { b } else { c } }",
            "const SEAM: [&str; 2] = [\"a\", \"b\"];",
            "pub(super) static SEAM: Map<A, B> = Map::new();",
            "pub async unsafe fn seam<A, B>(a: A) where A: C, B: D { b(); }",
            "impl<A, B> Seam<A, B> for C<A, B> { fn a() {} }",
        ] {
            let source = format!("mod a;\n#[cfg(test)]\n{item}\nconst RULES: &str = \"b\";\n");
            assert_eq!(
                left_after_tests(&source),
                "mod a; const RULES: &str = \"b\";",
                "{item}"
            );
        }
    }

    #[test]
    fn a_test_item_that_ends_with_what_holds_it_takes_nothing_after() {
        assert_eq!(
            left_after_tests("struct A { a: u8, #[cfg(test)] b: [u8; 2] } fn a() {}"),
            "struct A { a: u8, } fn a() {}"
        );
    }

    #[test]
    fn a_test_entry_of_a_list_ends_at_its_comma_and_the_entries_after_it_are_no_test() {
        for (source, left) in [
            (
                "enum A { #[cfg(test)] Probe, #[command(about = \"b\")] Ask(Ask) }",
                "enum A { , #[command(about = \"b\")] Ask(Ask) }",
            ),
            (
                "enum A { #[cfg(test)] #[command(about = \"a\")] Probe(u8, u8), Ask }",
                "enum A { , Ask }",
            ),
            (
                "enum A { #[cfg(test)] Probe { a: u8, b: u8 }, Ask }",
                "enum A { , Ask }",
            ),
            (
                "enum A { #[cfg(test)] Probe = 1 << 3, Ask }",
                "enum A { , Ask }",
            ),
            (
                "struct A { #[cfg(test)] pub(crate) a: [u8; 2], b: u8 }",
                "struct A { , b: u8 }",
            ),
            (
                "struct A(u8, #[doc(hidden)] #[cfg(test)] fn(u8) -> u8, B);",
                "struct A(u8, #[doc(hidden)] , B);",
            ),
            (
                "fn a<#[cfg(test)] const N: usize, B>() { b() }",
                "fn a<, B>() { b() }",
            ),
            (
                "const A: &[&str] = &[#[cfg(test)] \"a\", #[cfg(test)] \"b\", \"c\"];",
                "const A: &[&str] = &[, , \"c\"];",
            ),
            (
                "fn a() { match b { #[cfg(test)] A => \"a\", B => \"b\" } }",
                "fn a() { match b { , B => \"b\" } }",
            ),
        ] {
            assert_eq!(left_after_tests(source), left, "{source}");
        }
    }

    #[test]
    fn only_an_item_no_other_build_compiles_is_a_test() {
        for (condition, is_test) in [
            ("test", true),
            ("all(test, unix)", true),
            ("not(test)", false),
            ("any(test, unix)", false),
            ("feature = \"test\"", false),
        ] {
            let source = format!("#[cfg({condition})]\nmod a {{}}\n");
            assert_eq!(
                regions(&source).tests.len(),
                usize::from(is_test),
                "{condition}"
            );
        }
    }

    #[test]
    fn an_attribute_spans_its_brackets_and_text_that_looks_like_one_does_not_count() {
        let source =
            "#![deny(a)]\n#[arg(help = \"in ]\", list = [1])]\nconst A: &str = \"#[b]\";\n";
        let found: Vec<&str> = regions(source)
            .attributes
            .into_iter()
            .map(|at| &source[at])
            .collect();
        assert_eq!(
            found,
            ["#![deny(a)]", "#[arg(help = \"in ]\", list = [1])]"]
        );
    }
}
