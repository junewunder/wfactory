use super::Language;
use super::words::{Word, after_group, block, joined, text, words};
use crate::tests_seen::ReadTest;

const BEGINS_A_TEST: [&str; 3] = ["Test", "Fuzz", "Example"];
const SKIPS: [&str; 3] = ["Skip", "Skipf", "SkipNow"];

pub fn tests_in(source: &str) -> Vec<ReadTest> {
    let words = words(source, Language::Go);
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(word) = words.get(at) {
        if word.text != "func" {
            at = match word.text {
                "(" | "[" | "{" => after_group(&words, at),
                _ => at + 1,
            };
            continue;
        }
        let named_at = match text(&words, at + 1) {
            "(" => after_group(&words, at + 1),
            _ => at + 1,
        };
        let name = text(&words, named_at);
        let Some(opening) = (named_at..words.len()).find(|at| text(&words, *at) == "{") else {
            break;
        };
        let after = after_group(&words, opening);
        if BEGINS_A_TEST.iter().any(|begins| name.starts_with(begins)) {
            let given = text(&words, named_at + 2);
            let body = &words[opening..after];
            found.push(ReadTest {
                name: name.to_owned(),
                switched_off_by: skips(body, given),
                code: joined(&words[at..after]),
                body: block(body),
            });
        }
        at = after;
    }
    found
}

fn skips(body: &[Word<'_>], given: &str) -> Option<String> {
    body.windows(4).find_map(|four| {
        let [on, dot, does, opening] = four else {
            return None;
        };
        let is_on_the_test = on.text == given || on.text == ")";
        (is_on_the_test && dot.text == "." && opening.text == "(" && SKIPS.contains(&does.text))
            .then(|| format!("t.{}", does.text))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn functions_and_methods_named_as_tests_are_read_with_what_skips_them() {
        let source = "import (\n\t\"testing\"\n)\nfunc helper(r *R) { r.Skip(4) }\nfunc TestA(t *testing.T) { if testing.Short() { t.SkipNow() } }\nfunc (s *Suite) TestB() { s.T().Skip(\"x\") }\nfunc TestC(t *testing.T) { r.Skip(4) }\n";
        let read: Vec<(String, Option<String>)> = tests_in(source)
            .into_iter()
            .map(|test| (test.name, test.switched_off_by))
            .collect();
        let wanted = [
            ("TestA", Some("t.SkipNow")),
            ("TestB", Some("t.Skip")),
            ("TestC", None),
        ]
        .map(|(name, by)| (name.to_owned(), by.map(str::to_owned)));
        assert_eq!(read, wanted);
    }
}
