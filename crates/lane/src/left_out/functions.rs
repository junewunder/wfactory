use std::sync::LazyLock;

use regex::Regex;

pub(super) struct Whole {
    pub(super) name: String,
    pub(super) is_test: bool,
    pub(super) first: usize,
    pub(super) last: usize,
}

struct Head {
    name: String,
    ends_by_indent: bool,
    is_a_test_call: bool,
}

#[expect(clippy::expect_used, reason = "the pattern is a literal")]
static HEAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?x)^\s*(?:
            (?:pub(?:\([^)]*\))?\s+)?(?:(?:default|const|async|unsafe|extern(?:\s+"[^"]*")?)\s+)*fn\s+(?P<rust>\w+)
            | (?:async\s+)?def\s+(?P<python>\w+)
            | (?:export\s+)?(?:default\s+)?(?:async\s+)?function\b\s*\*?\s*(?P<script>[\w$]+)
            | func\s+(?:\([^)]*\)\s*)?(?P<go>\w+)
            | (?:it|test)(?:\.\w+)*\(\s*["'`](?P<call>[^"'`]+)["'`]
        )"#,
    )
    .expect("the pattern of a function's first line")
});

fn head_of(line: &str) -> Option<Head> {
    let found = HEAD.captures(line)?;
    let named = |kind| found.name(kind).map(|name| name.as_str().to_owned());
    let python = named("python");
    let call = named("call");
    Some(Head {
        ends_by_indent: python.is_some(),
        is_a_test_call: call.is_some(),
        name: named("rust")
            .or(python)
            .or_else(|| named("script"))
            .or_else(|| named("go"))
            .or(call)?,
    })
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn last_line(lines: &[&str], head: usize, ends_by_indent: bool) -> Option<usize> {
    let outer = indent(lines[head]);
    let opening = lines[head].trim_end();
    if !ends_by_indent && (opening.ends_with('}') || opening.ends_with(';')) {
        return Some(head);
    }
    let mut last = head;
    for (at, line) in lines.iter().enumerate().skip(head + 1) {
        let said = line.trim();
        if said.is_empty() {
            continue;
        }
        if ends_by_indent {
            if indent(line) <= outer && !said.starts_with(')') {
                return Some(last);
            }
            last = at;
        } else if indent(line) == outer
            && (said.starts_with('}') || (said.starts_with(')') && said.ends_with(';')))
        {
            return Some(at);
        }
    }
    ends_by_indent.then_some(last)
}

fn first_line(lines: &[&str], head: usize) -> usize {
    let belongs = |line: &&&str| {
        ["#[", "@", "//"]
            .iter()
            .any(|start| line.trim_start().starts_with(start))
    };
    head - lines[..head].iter().rev().take_while(belongs).count()
}

fn marks_a_test(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("#[") && !line.starts_with("#[cfg") && line.contains("test")
}

fn named(lines: &[&str], name: &str) -> usize {
    lines
        .iter()
        .filter(|line| head_of(line).is_some_and(|head| head.name == name))
        .count()
}

pub(super) fn wholly_left_out(lines: &[&str], is_left_out: &[bool], before: &str) -> Vec<Whole> {
    let before: Vec<&str> = before.lines().collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let head = at;
        at += 1;
        if !is_left_out[head] {
            continue;
        }
        let Some(Head {
            name,
            ends_by_indent,
            is_a_test_call,
        }) = head_of(lines[head])
        else {
            continue;
        };
        let Some(last) = last_line(lines, head, ends_by_indent) else {
            continue;
        };
        let says_something = (head..=last)
            .filter(|at| lines[*at].contains(char::is_alphanumeric))
            .collect::<Vec<_>>();
        let gone = says_something.iter().filter(|at| is_left_out[**at]).count();
        if gone * 2 < says_something.len() || named(lines, &name) <= named(&before, &name) {
            continue;
        }
        let first = first_line(lines, head);
        found.push(Whole {
            is_test: is_a_test_call
                || lines[first..head].iter().any(|line| marks_a_test(line))
                || name.starts_with("test_")
                || name.starts_with("Test"),
            name,
            first,
            last,
        });
        at = last + 1;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::wholly_left_out;

    fn found_in(text: &str, before: &str) -> Vec<(String, bool, usize, usize)> {
        let lines: Vec<&str> = text.lines().collect();
        wholly_left_out(&lines, &vec![true; lines.len()], before)
            .into_iter()
            .map(|whole| (whole.name, whole.is_test, whole.first + 1, whole.last + 1))
            .collect()
    }

    #[test]
    fn a_function_is_found_from_its_attributes_to_its_end_in_each_language() {
        for (text, name, is_test, last) in [
            (
                "#[test]\nfn lamps() {\n    if on {\n    }\n}\nrest",
                "lamps",
                true,
                5,
            ),
            (
                "#[cfg(test)]\npub(crate) async fn lamps(\n    on: bool,\n) -> u8 {\n    1\n}\n",
                "lamps",
                false,
                6,
            ),
            (
                "@slow\ndef test_lamps(\n    on,\n):\n    a = 1\n\n    return a\n\nrest = 1\n",
                "test_lamps",
                true,
                7,
            ),
            (
                "func (l *Lamp) On() bool {\n\treturn true\n}\n",
                "On",
                false,
                3,
            ),
            (
                "it('turns on', () => {\n  on();\n});\n",
                "turns on",
                true,
                3,
            ),
            ("export function lamps() { on() }\nrest", "lamps", false, 1),
        ] {
            let expected = [(name.to_owned(), is_test, 1, last)];
            assert_eq!(found_in(text, ""), expected, "{text}");
        }
    }

    #[test]
    fn a_function_the_ancestor_had_was_changed_and_not_added() {
        let changed = "fn lamps(on: bool) {\n    on;\n}\n";
        assert_eq!(found_in(changed, "fn lamps() {\n}\n"), []);
        assert_eq!(found_in(changed, "fn doors() {\n}\n").len(), 1);
    }
}
