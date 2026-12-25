use std::ops::Range;

use serde_json::{Map, Value};
use toml_edit::{Document, Item, TableLike};

use super::json_in_place::newline_of;

const LONGEST_LIST_ON_ONE_LINE: usize = 3;

#[derive(Debug, thiserror::Error)]
pub(super) enum Unfit {
    #[error("it is not TOML: {why}")]
    NotToml { why: String },
    #[error("no edit of the one entry leaves the rest of the file as it is")]
    NoPlace,
}

fn document(text: &str) -> Result<Document<&str>, Unfit> {
    Document::parse(text).map_err(|error| Unfit::NotToml {
        why: error.message().to_owned(),
    })
}

fn parsed(text: &str) -> Result<Value, Unfit> {
    toml::from_str(text).map_err(|error| Unfit::NotToml {
        why: error.message().to_owned(),
    })
}

pub(super) fn value_at(text: &str, path: &[&str; 2]) -> Result<Option<Value>, Unfit> {
    Ok(parsed(text)?
        .get(path[0])
        .and_then(|parent| parent.get(path[1]))
        .cloned())
}

pub(super) fn with_table(
    text: &str,
    path: &[&str; 2],
    keys: &[(&str, Value)],
) -> Result<String, Unfit> {
    let newline = newline_of(text);
    let written = match document(text)?.get(path[0]).and_then(Item::as_inline_table) {
        Some(parent) => {
            let member = format!("{} = {}", path[1], inline(keys, newline));
            let last = parent
                .iter()
                .map(|(_, value)| value.span().map(|span| span.end).ok_or(Unfit::NoPlace))
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .max();
            match last {
                Some(end) => replaced(text, end..end, &format!(", {member}")),
                None => {
                    let place = parent.span().ok_or(Unfit::NoPlace)?;
                    replaced(text, place, &format!("{{ {member} }}"))
                }
            }
        }
        None => {
            let gap = match text {
                "" => String::new(),
                _ if text.ends_with('\n') => newline.to_owned(),
                _ => newline.repeat(2),
            };
            format!("{text}{gap}{}", table(path, keys, newline))
        }
    };
    only_these_changed(text, written, path, keys)
}

pub(super) fn with_keys(
    text: &str,
    path: &[&str; 2],
    beside: &str,
    keys: &[(&str, Value)],
) -> Result<String, Unfit> {
    let newline = newline_of(text);
    let read = document(text)?;
    let entry = read
        .get(path[0])
        .and_then(Item::as_table_like)
        .and_then(|parent| parent.get(path[1]))
        .ok_or(Unfit::NoPlace)?;
    let table = entry.as_table_like().ok_or(Unfit::NoPlace)?;
    let before = start_of_key(table, beside)?;
    let line = &text[text[..before].rfind('\n').map_or(0, |end| end + 1)..before];
    let between = if entry.is_inline_table() {
        String::from(", ")
    } else {
        format!("{newline}{line}")
    };
    let mut edits = Vec::new();
    let mut added = String::new();
    for (key, value) in keys {
        let value = written(value, newline);
        match table.get(key) {
            Some(held) => edits.push((held.span().ok_or(Unfit::NoPlace)?, value)),
            None => added.push_str(&format!("{key} = {value}{between}")),
        }
    }
    edits.push((before..before, added));
    edits.sort_by_key(|(place, _)| std::cmp::Reverse(place.start));
    let changed = edits
        .into_iter()
        .fold(text.to_owned(), |text, (place, value)| {
            replaced(&text, place, &value)
        });
    only_these_changed(text, changed, path, keys)
}

fn start_of_key(table: &dyn TableLike, key: &str) -> Result<usize, Unfit> {
    table
        .get_key_value(key)
        .and_then(|(key, _)| key.span())
        .map(|span| span.start)
        .ok_or(Unfit::NoPlace)
}

fn replaced(text: &str, place: Range<usize>, value: &str) -> String {
    let mut text = text.to_owned();
    text.replace_range(place, value);
    text
}

fn only_these_changed(
    before: &str,
    after: String,
    path: &[&str; 2],
    keys: &[(&str, Value)],
) -> Result<String, Unfit> {
    let mut wanted = parsed(before)?;
    let entry = wanted
        .as_object_mut()
        .map(|top| top.entry(path[0]).or_insert_with(empty))
        .and_then(Value::as_object_mut)
        .map(|parent| parent.entry(path[1]).or_insert_with(empty))
        .and_then(Value::as_object_mut)
        .ok_or(Unfit::NoPlace)?;
    for (key, value) in keys {
        entry.insert((*key).to_owned(), value.clone());
    }
    match parsed(&after) {
        Ok(found) if found == wanted => Ok(after),
        _ => Err(Unfit::NoPlace),
    }
}

fn empty() -> Value {
    Value::Object(Map::new())
}

pub(super) fn table(path: &[&str; 2], keys: &[(&str, Value)], newline: &str) -> String {
    let lines: String = keys
        .iter()
        .map(|(key, value)| format!("{key} = {}{newline}", written(value, newline)))
        .collect();
    format!("[{}]{newline}{lines}", path.join("."))
}

fn inline(keys: &[(&str, Value)], newline: &str) -> String {
    let members: Vec<String> = keys
        .iter()
        .map(|(key, value)| format!("{key} = {}", written(value, newline)))
        .collect();
    format!("{{ {} }}", members.join(", "))
}

fn written(value: &Value, newline: &str) -> String {
    match value {
        Value::String(text) => toml_edit::Value::from(text.as_str()).to_string(),
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(|item| written(item, newline)).collect();
            if items.len() > LONGEST_LIST_ON_ONE_LINE {
                let between = format!(",{newline}    ");
                format!("[{newline}    {},{newline}]", items.join(between.as_str()))
            } else {
                format!("[{}]", items.join(", "))
            }
        }
        Value::Object(members) => {
            let members: Vec<String> = members
                .iter()
                .map(|(key, value)| {
                    format!(
                        "{} = {}",
                        toml_edit::Key::new(key.as_str()),
                        written(value, newline)
                    )
                })
                .collect();
            format!("{{ {} }}", members.join(", "))
        }
        plain => plain.to_string(),
    }
}
