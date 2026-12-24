use std::path::Path;

use anyhow::bail;

use crate::machine_first::{
    asked, changed_since_the_default_branch, commits_this_work_started_from,
};
use crate::test_items::{Word, words};

const FIX: &str = "another change that adds an entry writes the same length, the two merge without a conflict and the merged tree does not compile. Write the type as &[T] and the value as &[...], which hold no count, or for a constant that lists an enum use a length the compiler counts, such as strum's EnumCount";

#[derive(Debug, PartialEq, Eq)]
struct Counted<'source> {
    name: &'source str,
    length: &'source str,
    line: usize,
}

fn end_of_brackets(words: &[Word<'_>], open: usize) -> Option<usize> {
    if words.get(open)?.text != "[" {
        return None;
    }
    let mut depth = 0usize;
    for (at, word) in words.iter().enumerate().skip(open) {
        match word.text {
            "[" | "(" | "{" => depth += 1,
            "]" | ")" | "}" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            return Some(at);
        }
    }
    None
}

fn length_written_in(brackets: &[Word<'_>]) -> Option<usize> {
    let [.., separator, length, _] = brackets else {
        return None;
    };
    let is_a_number = length
        .text
        .starts_with(|first: char| first.is_ascii_digit());
    (separator.text == ";" && is_a_number).then_some(brackets.len() - 2)
}

fn counted_lists(source: &str) -> Vec<Counted<'_>> {
    let words = words(source);
    let counted_at = |at: usize| {
        let [keyword, name, colon] = words.get(at..at + 3)? else {
            return None;
        };
        if !["const", "static"].contains(&keyword.text) || colon.text != ":" {
            return None;
        }
        let type_opens = at + 3;
        let type_ends = end_of_brackets(&words, type_opens)?;
        let length = type_opens + length_written_in(&words[type_opens..=type_ends])?;
        if words.get(type_ends + 1)?.text != "=" {
            return None;
        }
        let value_opens = type_ends + 2;
        let value_ends = end_of_brackets(&words, value_opens)?;
        let repeats_one_value = length_written_in(&words[value_opens..=value_ends]).is_some();
        (!repeats_one_value).then(|| Counted {
            name: name.text,
            length: words[length].text,
            line: name.line_in(source),
        })
    };
    (0..words.len()).filter_map(counted_at).collect()
}

fn moved(here: &str, before: &[String]) -> Vec<String> {
    let before: Vec<Counted<'_>> = before
        .iter()
        .flat_map(|source| counted_lists(source))
        .collect();
    counted_lists(here)
        .into_iter()
        .filter_map(|list| {
            let mut earlier = before
                .iter()
                .filter(|other| other.name == list.name)
                .map(|other| other.length)
                .peekable();
            let first = *earlier.peek()?;
            (!earlier.any(|length| length == list.length)).then(|| {
                format!(
                    "{}: this change moves the length of {} from {first} to {}",
                    list.line, list.name, list.length
                )
            })
        })
        .collect()
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let started_from = commits_this_work_started_from(root)?;
    if started_from.is_empty() {
        println!(
            "counted list lint: compared nothing, since HEAD shares no commit with the default branch"
        );
        return Ok(());
    }
    let mut found = Vec::new();
    for file in changed_since_the_default_branch(root)? {
        let path = root.join(&file);
        if !file.ends_with(".rs") || !path.is_file() {
            continue;
        }
        let mut before = Vec::new();
        for commit in &started_from {
            before.extend(asked(root, &["show", &format!("{commit}:{file}")])?);
        }
        let here = std::fs::read_to_string(path)?;
        found.extend(
            moved(&here, &before)
                .into_iter()
                .map(|problem| format!("{file}:{problem}")),
        );
    }
    if found.is_empty() {
        return Ok(());
    }
    bail!("{}\n{FIX}", found.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::{Counted, check, counted_lists, moved};
    use crate::files::tests::Checkout;

    const LIST: &str = "crates/any/src/lib.rs";
    const TWO: &str = "const LAMPS: [&str; 2] = [\n    \"a\",\n    \"b\",\n];\n";
    const THREE: &str = "const LAMPS: [&str; 3] = [\n    \"a\",\n    \"b\",\n    \"c\",\n];\n";
    const THREE_UNCOUNTED: &str =
        "const LAMPS: &[&str] = &[\n    \"a\",\n    \"b\",\n    \"c\",\n];\n";

    #[test]
    fn only_a_list_whose_length_is_a_written_number_is_counted() {
        let source = "impl Lamp {\n    pub const ALL: [Lamp; 2] = [Lamp::A, Lamp::B];\n}\nstatic PAIRS: [(&str, [u8; 2]); 1] = [(\"a\", [1, 2])];\n";
        let counted = |name, length, line| Counted { name, length, line };
        assert_eq!(
            counted_lists(source),
            [counted("ALL", "2", 2), counted("PAIRS", "1", 4)]
        );
        for uncounted in [
            THREE_UNCOUNTED,
            "const ALL: [Lamp; Lamp::COUNT] = [Lamp::A, Lamp::B];",
            "const ZEROS: [u8; 32] = [0; 32];",
            "const TEXT: &str = \"const A: [u8; 1] = [1];\";",
            "const KEY: [u8; 32] = key();",
        ] {
            assert_eq!(counted_lists(uncounted), [], "{uncounted}");
        }
    }

    #[test]
    fn a_length_is_moved_only_when_it_is_none_of_the_lengths_it_had() {
        let before = [TWO, THREE].map(String::from);
        assert!(moved(THREE, &before).is_empty());
        assert!(moved(THREE, &[]).is_empty());
        assert_eq!(moved(THREE, &before[..1]).len(), 1);
    }

    #[test]
    fn a_change_that_raises_a_written_length_is_refused_until_the_list_holds_no_count() {
        let checkout = Checkout::on_main(&[(LIST, TWO)]);
        checkout.git(&["switch", "-q", "-c", "work"]);
        checkout.put(LIST, THREE);
        for committed in [false, true] {
            if committed {
                checkout.commit();
            }
            let said = check(checkout.root()).unwrap_err().to_string();
            assert!(
                said.starts_with(
                    "crates/any/src/lib.rs:1: this change moves the length of LAMPS from 2 to 3\n"
                ) && said.contains("Write the type as &[T] and the value as &[...]"),
                "{said}"
            );
        }
        checkout.put(LIST, THREE_UNCOUNTED);
        check(checkout.root()).unwrap();
    }
}
