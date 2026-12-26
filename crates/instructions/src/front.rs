use std::collections::BTreeMap;

const FENCE: &str = "---";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Front(BTreeMap<String, Vec<String>>);

impl Front {
    pub fn text(&self, key: &str) -> Option<String> {
        let text = self.0.get(key)?.join(", ");
        (!text.trim().is_empty()).then_some(text)
    }

    pub fn is(&self, key: &str, value: &str) -> bool {
        self.text(key)
            .is_some_and(|text| text.eq_ignore_ascii_case(value))
    }

    pub fn globs(&self, key: &str) -> Vec<String> {
        self.0
            .get(key)
            .into_iter()
            .flatten()
            .flat_map(|item| at_commas(item))
            .collect()
    }
}

pub fn split(text: &str) -> (Option<Front>, &str) {
    let mut at = 0;
    let mut lines = Vec::new();
    for (n, line) in text.split_inclusive('\n').enumerate() {
        at += line.len();
        let line = line.trim_end();
        match (n, line == FENCE) {
            (0, true) => {}
            (0, false) => break,
            (_, true) => return (Some(Front(read(&lines))), &text[at..]),
            (_, false) => lines.push(line),
        }
    }
    (None, text)
}

pub fn says_false(yaml: &str, key: &str) -> bool {
    values_at_any_depth(yaml, key).any(|value| value.eq_ignore_ascii_case("false"))
}

pub fn values_at_any_depth(yaml: &str, key: &str) -> impl Iterator<Item = String> {
    yaml.lines().filter_map(move |line| {
        line.trim()
            .strip_prefix(key)
            .and_then(|rest| rest.trim_start().strip_prefix(':'))
            .map(scalar)
    })
}

fn read(lines: &[&str]) -> BTreeMap<String, Vec<String>> {
    let mut read = BTreeMap::new();
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        at += 1;
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if line.starts_with([' ', '\t', '#', '-']) {
            continue;
        }
        let own = lines[at..]
            .iter()
            .take_while(|line| line.is_empty() || line.starts_with([' ', '\t', '-', ']']))
            .count();
        let more = &lines[at..at + own];
        at += own;
        read.insert(key.trim().to_owned(), values(value.trim(), more));
    }
    read
}

fn values(value: &str, more: &[&str]) -> Vec<String> {
    let trimmed = || more.iter().map(|line| line.trim());
    if value.starts_with(['|', '>']) {
        return vec![trimmed().collect::<Vec<_>>().join(" ").trim().to_owned()];
    }
    if value.is_empty() || value.starts_with('#') {
        return trimmed()
            .filter_map(|line| Some(scalar(line.strip_prefix('-')?)))
            .collect();
    }
    let whole = std::iter::once(value)
        .chain(trimmed())
        .collect::<Vec<_>>()
        .join(" ");
    match whole
        .strip_prefix('[')
        .and_then(|rest| rest.rsplit_once(']'))
    {
        Some((items, _)) => at_commas(items),
        None => vec![scalar(&whole)],
    }
}

fn scalar(text: &str) -> String {
    let text = text.trim();
    for quote in ['"', '\''] {
        if let Some((quoted, _)) = text
            .strip_prefix(quote)
            .and_then(|rest| rest.rsplit_once(quote))
        {
            return quoted.to_owned();
        }
    }
    let text = text.split(" #").next().unwrap_or_default();
    text.trim().to_owned()
}

fn at_commas(text: &str) -> Vec<String> {
    let mut items = vec![String::new()];
    let mut braces = 0_usize;
    let mut quote = None;
    for letter in text.chars() {
        match letter {
            '"' | '\'' if quote.is_none() => quote = Some(letter),
            _ if quote == Some(letter) => quote = None,
            '{' => braces += 1,
            '}' => braces = braces.saturating_sub(1),
            _ => {}
        }
        if letter == ',' && braces == 0 && quote.is_none() {
            items.push(String::new());
        } else if let Some(item) = items.last_mut() {
            item.push(letter);
        }
    }
    items
        .iter()
        .map(|item| scalar(item))
        .filter(|item| !item.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{says_false, split};

    #[test]
    fn globs_are_read_from_every_way_a_front_matter_writes_a_list() {
        for written in [
            "paths: src/**/*.{ts,tsx}, docs/a.md",
            "paths: \"src/**/*.{ts,tsx}, docs/a.md\"",
            "paths: [\"src/**/*.{ts,tsx}\", 'docs/a.md']",
            "paths: [\n  \"src/**/*.{ts,tsx}\",\n  docs/a.md\n]",
            "paths:\n  - \"src/**/*.{ts,tsx}\"\n  - docs/a.md # one",
            "paths:\n- src/**/*.{ts,tsx}\n- docs/a.md",
        ] {
            let text = format!("---\nname: a\n{written}\nother: b\n---\nbody\n");
            let (front, body) = split(&text);
            let front = front.unwrap();
            assert_eq!(
                front.globs("paths"),
                ["src/**/*.{ts,tsx}", "docs/a.md"],
                "{written}"
            );
            assert_eq!(front.text("other").as_deref(), Some("b"), "{written}");
            assert_eq!(body, "body\n");
        }
    }

    #[test]
    fn a_description_is_read_whole_with_colons_in_it_or_over_several_lines() {
        for written in [
            "description: Use when: it greets",
            "description: 'Use when: it greets'",
            "description: >-\n  Use when:\n  it greets",
            "description: Use when:\n  it greets",
        ] {
            let text = format!("---\r\n{written}\r\n---\r\n");
            let front = split(&text).0.unwrap();
            assert_eq!(
                front.text("description").as_deref(),
                Some("Use when: it greets"),
                "{written}"
            );
        }
    }

    #[test]
    fn text_without_a_closed_front_matter_is_all_body() {
        for text in ["", "a\n---\nb: c\n---\n", "---\na: b\n"] {
            assert_eq!(split(text), (None, text));
        }
        assert!(says_false("policy:\n  allow: false\n", "allow"));
        assert!(!says_false("policy:\n  allow: true\n", "allow"));
    }
}
