use std::collections::BTreeSet;
use std::ops::Range;

use ra_ap_rustc_lexer::{DocStyle, FrontmatterAllowed, TokenKind, strip_shebang, tokenize};

use crate::marks::Stops;
use crate::rust_tests::build_only_in_tests;

const LOGS: [&str; 12] = [
    "trace",
    "debug",
    "info",
    "warn",
    "error",
    "event",
    "trace_span",
    "debug_span",
    "info_span",
    "warn_span",
    "error_span",
    "span",
];

const WORDS_OF_AN_EMPTY_BLOCK: usize = 2;

#[derive(Clone, Copy)]
struct Word<'a> {
    text: &'a str,
    at: usize,
    is_doc: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestFunction {
    pub name: String,
    pub code: String,
    pub body: Option<String>,
    pub ignored: Vec<Stops>,
    pub ignored_at: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredModule {
    pub inside: Vec<String>,
    pub name: String,
    pub path: Option<String>,
    pub only_for_tests: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedLint {
    pub name: String,
    pub only_if: String,
    pub on: String,
    pub attribute: Range<usize>,
    pub at: Range<usize>,
}

struct Block<'a> {
    module: Option<&'a str>,
    only_with_tests: bool,
}

#[derive(Default)]
struct Marks {
    test: bool,
    ignored: Vec<Stops>,
    ignored_at: Vec<usize>,
}

fn words(source: &str) -> Vec<Word<'_>> {
    let mut at = strip_shebang(source).unwrap_or(0);
    let mut words = Vec::new();
    for token in tokenize(&source[at..], FrontmatterAllowed::Yes) {
        let end = at + token.len as usize;
        let is_doc = matches!(
            token.kind,
            TokenKind::LineComment {
                doc_style: Some(DocStyle::Outer)
            } | TokenKind::BlockComment {
                doc_style: Some(DocStyle::Outer),
                ..
            }
        );
        let says_nothing = matches!(
            token.kind,
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        );
        if is_doc || !says_nothing {
            words.push(Word {
                text: &source[at..end],
                at,
                is_doc,
            });
        }
        at = end;
    }
    words
}

fn text<'a>(words: &[Word<'a>], at: usize) -> &'a str {
    words.get(at).map_or("", |word| word.text)
}

fn after_group(words: &[Word<'_>], opening: usize) -> usize {
    let mut depth = 0usize;
    for (at, word) in words.iter().enumerate().skip(opening) {
        match word.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            return at + 1;
        }
    }
    words.len()
}

fn after_visibility(words: &[Word<'_>], at: usize) -> usize {
    match text(words, at + 1) {
        "(" => after_group(words, at + 1),
        _ => at + 1,
    }
}

fn path_named(attribute: &[Word<'_>]) -> Option<String> {
    match attribute {
        [_, _, name, equals, path, _] if name.text == "path" && equals.text == "=" => {
            let quoted = path.text.trim_start_matches('r').trim_matches('#');
            Some(quoted.strip_prefix('"')?.strip_suffix('"')?.to_owned())
        }
        _ => None,
    }
}

fn with_attribute(before: Option<Range<usize>>, attribute: &[Word<'_>]) -> Option<Range<usize>> {
    let (first, last) = (attribute.first()?, attribute.last()?);
    let start = before.map_or(first.at, |before| before.start);
    Some(start..last.at + last.text.len())
}

fn builds_only_with_tests(source: &str, attributes: Option<Range<usize>>) -> bool {
    attributes.is_some_and(|attributes| build_only_in_tests(&source[attributes]))
}

fn marks_a_test(attribute: &[Word<'_>]) -> bool {
    attribute
        .iter()
        .skip(2)
        .map(|word| word.text)
        .take_while(|word| !matches!(*word, "(" | "]" | "="))
        .last()
        == Some("test")
}

fn marks_as_ignored(attribute: &[Word<'_>]) -> Option<Stops> {
    match text(attribute, 2) {
        "ignore" => Some(Stops::Always),
        "cfg_attr" => attribute
            .windows(2)
            .any(|pair| pair[0].text == "," && pair[1].text == "ignore")
            .then_some(Stops::Sometimes),
        _ => None,
    }
}

fn test_modules(source: &str) -> Vec<Range<usize>> {
    let words = words(source);
    let mut found = Vec::new();
    let mut attributes: Option<Range<usize>> = None;
    let mut at = 0;
    while let Some(word) = words.get(at) {
        match (word.text, text(&words, at + 1)) {
            _ if word.is_doc => {
                attributes = with_attribute(attributes, &words[at..=at]);
                at += 1;
            }
            ("#", "[") => {
                let after = after_group(&words, at + 1);
                attributes = with_attribute(attributes, &words[at..after]);
                at = after;
            }
            ("pub", _) => at = after_visibility(&words, at),
            ("mod", _) => {
                let after = match text(&words, at + 2) {
                    "{" => after_group(&words, at + 2),
                    _ => (at + 3).min(words.len()),
                };
                let whole = with_attribute(attributes.clone(), &words[at..after]);
                if builds_only_with_tests(source, attributes.take()) {
                    found.extend(whole);
                }
                at = after;
            }
            (what, _) => {
                attributes = None;
                at = match what {
                    "(" | "[" | "{" => after_group(&words, at),
                    _ => at + 1,
                };
            }
        }
    }
    found
}

fn without(source: &str, ranges: &[Range<usize>]) -> String {
    let mut kept = String::new();
    let mut from = 0;
    for range in ranges {
        kept.push_str(&source[from..range.start]);
        from = range.end;
    }
    kept.push_str(&source[from..]);
    kept
}

#[derive(Debug, PartialEq, Eq)]
pub enum TakenBack {
    NothingButTests,
    AsAtTheBase,
    WithTheCandidatesTests(String),
}

pub fn taken_back(base: &str, candidate: &str) -> TakenBack {
    let modules = test_modules(candidate);
    if modules.is_empty() {
        return TakenBack::AsAtTheBase;
    }
    let before = without(base, &test_modules(base));
    if before.trim_end() == without(candidate, &modules).trim_end() {
        return TakenBack::NothingButTests;
    }
    let mut source = before.trim_end().to_owned();
    for module in modules {
        source.push_str("\n\n");
        source.push_str(&candidate[module]);
    }
    source.push('\n');
    TakenBack::WithTheCandidatesTests(source)
}

pub fn differ_only_in_tests(one: &str, other: &str) -> bool {
    let code = |source: &str| -> Vec<String> {
        words(&without(source, &test_modules(source)))
            .iter()
            .map(|word| word.text.to_owned())
            .collect()
    };
    code(one) == code(other)
}

pub fn logs_something_new(before: &str, after: &str) -> bool {
    !said_in_logs(after).is_subset(&said_in_logs(before))
}

fn said_in_logs(source: &str) -> BTreeSet<String> {
    let code = without(source, &test_modules(source));
    let words = words(&code);
    let calls = words.windows(3).enumerate().filter(|(_, call)| {
        LOGS.contains(&call[0].text)
            && call[1].text == "!"
            && ["(", "[", "{"].contains(&call[2].text)
    });
    calls
        .flat_map(|(at, _)| &words[at + 2..after_group(&words, at + 2)])
        .filter(|word| word.text.starts_with('"'))
        .map(|word| word.text.to_owned())
        .collect()
}

pub fn builds_only_for_tests(module: &str, declared_in: &str) -> bool {
    test_modules(declared_in)
        .into_iter()
        .any(|range| declared_in[range].ends_with(&format!("mod {module};")))
}

pub fn declared_modules(source: &str) -> Vec<DeclaredModule> {
    let words: Vec<Word<'_>> = words(source)
        .into_iter()
        .filter(|word| !word.is_doc)
        .collect();
    let mut found = Vec::new();
    let mut inside: Vec<Block<'_>> = Vec::new();
    let mut path = None;
    let mut attributes = None;
    let mut at = 0;
    while let Some(word) = words.get(at) {
        match (word.text, text(&words, at + 1), text(&words, at + 2)) {
            ("#", "[", _) => {
                let after = after_group(&words, at + 1);
                path = path_named(&words[at..after]).or(path);
                attributes = with_attribute(attributes, &words[at..after]);
                at = after;
                continue;
            }
            ("pub", ..) => {
                at = after_visibility(&words, at);
                continue;
            }
            ("mod", name, ";") => found.push(DeclaredModule {
                inside: inside
                    .iter()
                    .filter_map(|block| block.module)
                    .map(String::from)
                    .collect(),
                name: name.to_owned(),
                path: path.take(),
                only_for_tests: match inside.first() {
                    Some(outermost) => outermost.only_with_tests,
                    None => builds_only_with_tests(source, attributes.take()),
                },
            }),
            ("mod", name, "{") => {
                path = None;
                inside.push(Block {
                    module: Some(name),
                    only_with_tests: builds_only_with_tests(source, attributes.take()),
                });
                at += 3;
                continue;
            }
            ("{", ..) => {
                path = None;
                inside.push(Block {
                    module: None,
                    only_with_tests: false,
                });
            }
            ("}", ..) => {
                path = None;
                inside.pop();
            }
            _ => path = None,
        }
        attributes = None;
        at += 1;
    }
    found
}

pub fn test_functions(source: &str) -> Vec<TestFunction> {
    let words: Vec<Word<'_>> = words(source)
        .into_iter()
        .filter(|word| !word.is_doc)
        .collect();
    let mut found = Vec::new();
    let mut inside: Vec<Option<&str>> = Vec::new();
    let mut marks = Marks::default();
    let mut at = 0;
    while let Some(word) = words.get(at) {
        let next = text(&words, at + 1);
        match (word.text, next) {
            ("#", "[") => {
                let after = after_group(&words, at + 1);
                marks.test |= marks_a_test(&words[at..after]);
                if let Some(stops) = marks_as_ignored(&words[at..after]) {
                    marks.ignored.push(stops);
                    marks.ignored_at.push(word.at);
                }
                at = after;
                continue;
            }
            ("pub", _) => {
                at = after_visibility(&words, at);
                continue;
            }
            ("async" | "unsafe" | "const" | "extern", _) => {}
            ("fn", name) if marks.test && name != "$" => {
                let marks = std::mem::take(&mut marks);
                let opening = (at..words.len())
                    .find(|at| text(&words, *at) == "{")
                    .unwrap_or(words.len());
                let after = after_group(&words, opening);
                let path = inside.iter().flatten().copied().chain([name]);
                let joined = |words: &[Word<'_>]| {
                    let texts: Vec<&str> = words.iter().map(|word| word.text).collect();
                    texts.join(" ")
                };
                let body = words.get(opening..after).unwrap_or_default();
                found.push(TestFunction {
                    name: path.collect::<Vec<_>>().join("::"),
                    code: joined(&words[at..after]),
                    body: (body.len() > WORDS_OF_AN_EMPTY_BLOCK).then(|| joined(body)),
                    ignored: marks.ignored,
                    ignored_at: marks.ignored_at,
                });
                at = after;
                continue;
            }
            ("mod", name) if text(&words, at + 2) == "{" => {
                marks = Marks::default();
                inside.push(Some(name));
                at += 3;
                continue;
            }
            ("{", _) => {
                marks = Marks::default();
                inside.push(None);
            }
            ("}", _) => {
                marks = Marks::default();
                inside.pop();
            }
            _ => marks = Marks::default(),
        }
        at += 1;
    }
    found
}

fn opens_an_attribute(words: &[Word<'_>], at: usize) -> Option<usize> {
    let opening = at + 1 + usize::from(text(words, at + 1) == "!");
    (text(words, at) == "#" && text(words, opening) == "[").then_some(opening)
}

fn texts(words: &[Word<'_>]) -> String {
    words.iter().map(|word| word.text).collect()
}

pub fn allowed_lints(source: &str) -> Vec<AllowedLint> {
    let words: Vec<Word<'_>> = words(source)
        .into_iter()
        .filter(|word| !word.is_doc)
        .collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at < words.len() {
        let Some(opening) = opens_an_attribute(&words, at) else {
            at += 1;
            continue;
        };
        let after = after_group(&words, opening);
        let mut item = after;
        while let Some(opening) = opens_an_attribute(&words, item) {
            item = after_group(&words, opening);
        }
        let on = words
            .get(item)
            .and_then(|word| source[word.at..].lines().next())
            .unwrap_or_default()
            .trim_end();
        for allows in opening + 1..after {
            let follows = text(&words, allows - 1);
            let is_the_attribute =
                allows == opening + 1 || follows == "," && text(&words, opening + 1) == "cfg_attr";
            if !is_the_attribute
                || !["allow", "expect"].contains(&text(&words, allows))
                || text(&words, allows + 1) != "("
            {
                continue;
            }
            let end = after_group(&words, allows + 1);
            let listed = words.get(allows + 2..end - 1).unwrap_or_default();
            for lint in listed.split(|word| word.text == ",") {
                let (Some(first), Some(last)) = (lint.first(), lint.last()) else {
                    continue;
                };
                if text(lint, 1) == "=" {
                    continue;
                }
                found.push(AllowedLint {
                    name: texts(lint),
                    only_if: texts(&words[opening + 1..allows]),
                    on: on.to_owned(),
                    attribute: words[at].at..words[allows + 1].at,
                    at: first.at..last.at + last.text.len(),
                });
            }
        }
        at = after;
    }
    found
}

pub fn tests_outside_test_modules(source: &str) -> Vec<TestFunction> {
    test_functions(&without(source, &test_modules(source)))
}

#[cfg(test)]
mod tests {
    use crate::marks::Stops;

    use super::{
        TakenBack, builds_only_for_tests, differ_only_in_tests, logs_something_new, taken_back,
        test_functions,
    };

    #[test]
    fn tests_are_named_by_their_modules_and_quoted_or_unmarked_functions_are_not_tests() {
        let source = "// #[test] fn noted() {}\nconst S: &str = \"#[test] fn quoted() { }}\";\nfn helper() { if a { b } }\n#[test]\n#[should_panic(expected = \"]\")]\nfn top() {}\nmod tests {\n    mod deep {\n        #[tokio::test(flavor = \"current_thread\")]\n        pub(crate) async fn inner() { let c = '{'; }\n    }\n    fn unmarked() {}\n    #[test]\n    fn after() {}\n}\nmacro_rules! m { ($n:ident) => { #[test] fn $n() {} } }\n#[cfg(test)]\nfn seam() {}\n";
        let names: Vec<String> = test_functions(source)
            .into_iter()
            .map(|test| test.name)
            .collect();
        assert_eq!(names, ["top", "tests::deep::inner", "tests::after"]);
    }

    #[test]
    fn a_test_is_ignored_by_its_own_attribute_in_any_order_and_not_by_a_neighbours() {
        let source = "#[ignore]\n#[test]\nfn before() {}\n#[test]\n#[ignore = \"slow\"]\nfn after() {}\n#[test]\n#[cfg_attr(unix, ignore = \"slow\")]\nfn on_unix() {}\n#[ignore]\nfn helper() {}\n#[test]\n#[should_panic(expected = \"ignore\")]\nfn runs() {}\n#[test]\n#[cfg_attr(ignore, should_panic)]\nfn runs_too() {}\n";
        let ignored: Vec<(String, Vec<Stops>)> = test_functions(source)
            .into_iter()
            .map(|test| (test.name, test.ignored))
            .collect();
        assert_eq!(
            ignored,
            [
                ("before", vec![Stops::Always]),
                ("after", vec![Stops::Always]),
                ("on_unix", vec![Stops::Sometimes]),
                ("runs", vec![]),
                ("runs_too", vec![]),
            ]
            .map(|(name, ignored)| (name.to_owned(), ignored))
        );
    }

    #[test]
    fn a_source_file_goes_back_to_the_base_with_the_candidates_test_modules() {
        let base = "fn a() { old }\n\n#[cfg(test)]\nmod tests { old }\n";
        let candidate = "#[cfg(test)]\nmod first;\nfn a() { new }\n#[cfg(not(test))]\nmod real {}\n\n/// Tests.\n#[cfg(all(test, unix))]\n#[allow(x)]\npub(crate) mod tests { new }\n";
        assert_eq!(
            taken_back(base, candidate),
            TakenBack::WithTheCandidatesTests(String::from(
                "fn a() { old }\n\n#[cfg(test)]\nmod first;\n\n/// Tests.\n#[cfg(all(test, unix))]\n#[allow(x)]\npub(crate) mod tests { new }\n"
            ))
        );
    }

    #[test]
    fn a_module_that_also_builds_outside_tests_or_never_in_them_goes_back_with_the_code() {
        for attributes in [
            "#[cfg(any(test, feature = \"test-util\"))]",
            "#[cfg(not(any(test, loom)))]",
            "#[cfg(test)]\n#[cfg(not(test))]",
        ] {
            for body in [";", " { new }"] {
                let candidate = format!("fn a() {{}}\n{attributes}\nmod fake{body}\n");
                assert_eq!(
                    taken_back("fn a() {}\n", &candidate),
                    TakenBack::AsAtTheBase,
                    "{candidate}"
                );
            }
        }
    }

    #[test]
    fn a_file_that_changed_only_its_test_module_has_nothing_to_take_back() {
        let with = |tests: &str| format!("fn a() {{}}\n{tests}");
        let module = with("\n#[cfg(test)]\nmod tests { new }\n");
        assert_eq!(taken_back(&with(""), &module), TakenBack::NothingButTests);
        let old = with("\n#[cfg(test)]\nmod tests { old }\n");
        assert_eq!(taken_back(&old, &module), TakenBack::NothingButTests);
        assert_eq!(taken_back(&old, &with("")), TakenBack::AsAtTheBase);
    }

    #[test]
    fn sources_differ_only_in_tests_when_nothing_outside_a_test_module_does() {
        let code = "fn a() {}\n\nfn b() {}\n";
        let tested = "fn a() {}\n\n#[cfg(test)]\nmod a_tests;\n\nfn b() {}\n#[cfg(test)]\nmod tests { fn c() {} }\n";
        assert!(differ_only_in_tests(code, tested) && differ_only_in_tests(tested, code));
        assert!(!differ_only_in_tests(tested, "fn a() {}\n"));
        assert!(!differ_only_in_tests(
            code,
            "fn a() {}\nmod new_tests;\nfn b() {}\n"
        ));
        assert!(builds_only_for_tests("a_tests", tested));
        for (module, source) in [
            ("tests", tested),
            ("new_tests", "mod new_tests;\n#[cfg(test)]\nmod tests;\n"),
            ("b", "#[cfg(test)]\nmod a_b;\n"),
        ] {
            assert!(!builds_only_for_tests(module, source), "{module}");
        }
    }

    #[test]
    fn a_new_or_renamed_event_or_span_is_something_new_and_other_code_is_not() {
        let before = "fn a() { tracing::info!(name: \"a.b\", unit = 1, \"a.b\"); }\n";
        for added in [
            "fn b() { tracing::warn!(\n    name: \"c.d\",\n    \"c.d\"\n); }\n",
            "fn b() { match c { D => info!(why = f(d), \"c.d\"), } }\n",
            "fn b() { let _span = tracing::info_span!(\"c\", unit); }\n",
        ] {
            assert!(
                logs_something_new(before, &format!("{before}{added}")),
                "{added}"
            );
        }
        assert!(logs_something_new(before, &before.replace("a.b", "a.c")));
        for same in [
            "",
            "fn b() { println!(\"c.d\"); }\n",
            "fn b() { tracing::info!(\"a.b\"); }\n",
            "#[cfg(test)]\nmod tests { fn b() { tracing::info!(\"c.d\"); } }\n",
        ] {
            assert!(
                !logs_something_new(before, &format!("{before}{same}")),
                "{same}"
            );
        }
        assert!(!logs_something_new(before, ""));
    }
}
