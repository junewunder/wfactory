use std::ops::Range;

use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, strip_shebang, tokenize};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Regions {
    pub attributes: Vec<Range<usize>>,
    pub tests: Vec<Range<usize>>,
}

struct Word<'source> {
    text: &'source str,
    at: Range<usize>,
}

fn words(source: &str) -> Vec<Word<'_>> {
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

fn attribute_end(words: &[Word], start: usize) -> Option<usize> {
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

fn item_end(words: &[Word], start: usize) -> usize {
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
            _ => {}
        }
    }
    words.len()
}

pub fn regions(source: &str) -> Regions {
    let words = words(source);
    let span = |from: usize, to: usize| words[from].at.start..words[to - 1].at.end;
    let mut found = Regions::default();
    let mut at = 0;
    while at < words.len() {
        let Some(mut end) = attribute_end(&words, at) else {
            at += 1;
            continue;
        };
        found.attributes.push(span(at, end));
        if compiles_only_in_tests(&words[at..end]) {
            while let Some(next) = attribute_end(&words, end) {
                end = next;
            }
            end = item_end(&words, end);
            found.tests.push(span(at, end));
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
