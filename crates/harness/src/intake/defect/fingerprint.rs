use serde_json::json;
use sha2::{Digest, Sha256};

use super::on_one_line;

const TEMPORARY: &str = "<temporary>";
const COUNT: &str = "<count>";
const UNITS: &[&str] = &["ns", "us", "µs", "ms", "s", "m", "h", "B", "KB", "MB", "GB"];

pub fn of(command: &str, first_line: &str) -> String {
    let command = each_word(&on_one_line(command), is_in_a_path, without_temporary_root);
    let output = each_word(&on_one_line(first_line), is_in_a_path, |word| {
        each_word(
            &without_temporary_root(word),
            is_in_a_count,
            without_count_or_plural,
        )
    });
    format!("{:x}", Sha256::digest(json!([command, output]).to_string()))
}

fn each_word(
    text: &str,
    is_in_a_word: impl Fn(char) -> bool,
    change: impl Fn(&str) -> String,
) -> String {
    text.split_inclusive(|c| !is_in_a_word(c))
        .map(|piece| {
            let word = piece.trim_end_matches(|c| !is_in_a_word(c));
            format!("{}{}", change(word), &piece[word.len()..])
        })
        .collect()
}

fn is_in_a_path(c: char) -> bool {
    c.is_alphanumeric() || "/._-+@%~#$,".contains(c)
}

fn is_in_a_count(c: char) -> bool {
    c.is_alphanumeric() || "._,".contains(c)
}

fn without_temporary_root(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    let root = (1..=parts.len())
        .filter_map(|end| match &parts[..end] {
            [.., "", "tmp"]
            | [.., "var" | "private" | "target", "tmp"]
            | [.., ".wf", "work"]
            | [.., "var", "folders", _, _, "T"] => Some(end + 1),
            [.., name] if name.starts_with(".tmp") => Some(end),
            _ => None,
        })
        .max();
    match root {
        Some(end) => std::iter::once(TEMPORARY)
            .chain(parts.get(end..).unwrap_or_default().iter().copied())
            .collect::<Vec<&str>>()
            .join("/"),
        None => path.to_owned(),
    }
}

fn without_count_or_plural(word: &str) -> String {
    let is_count = word.starts_with(|c: char| c.is_ascii_digit())
        && word
            .split(|c: char| c.is_ascii_digit() || c == '.' || c == ',')
            .all(|unit| unit.is_empty() || UNITS.contains(&unit));
    if is_count {
        COUNT.to_owned()
    } else {
        word.strip_suffix('s').unwrap_or(word).to_owned()
    }
}
