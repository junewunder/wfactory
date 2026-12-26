use std::ops::Range;

use serde_json::{Map, Value};
use toml_edit::{Document, Item, Table, TableLike};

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

pub(super) fn without_table(text: &str, path: &[&str; 2]) -> Result<String, Unfit> {
    let read = document(text)?;
    let Some(parent) = read.get(path[0]) else {
        return Ok(text.to_owned());
    };
    let Some((key, entry)) = parent
        .as_table_like()
        .and_then(|parent| parent.get_key_value(path[1]))
    else {
        return Ok(text.to_owned());
    };
    let mut gone = Vec::new();
    match entry {
        Item::Table(table) => {
            headed_parts(table, &mut gone)?;
            for part in &mut gone {
                *part = whole_lines(text, part.clone(), true);
            }
        }
        value => {
            let start = key.span().ok_or(Unfit::NoPlace)?.start;
            let member = start..value.span().ok_or(Unfit::NoPlace)?.end;
            gone.push(if parent.is_inline_table() {
                with_its_comma(text, member)
            } else {
                whole_lines(text, member, false)
            });
        }
    }
    gone.sort_by_key(|part| std::cmp::Reverse(part.start));
    let left = gone
        .into_iter()
        .fold(text.to_owned(), |text, part| replaced(&text, part, ""));
    let mut wanted = parsed(text)?;
    let servers = wanted[path[0]].as_object_mut().ok_or(Unfit::NoPlace)?;
    servers.shift_remove(path[1]);
    let none_left = servers.is_empty();
    let found = parsed(&left)?;
    if found == wanted {
        return Ok(left);
    }
    if none_left && let Some(top) = wanted.as_object_mut() {
        top.shift_remove(path[0]);
    }
    if found == wanted {
        Ok(left)
    } else {
        Err(Unfit::NoPlace)
    }
}

fn headed_parts(table: &Table, parts: &mut Vec<Range<usize>>) -> Result<(), Unfit> {
    if !table.is_implicit() && !table.is_dotted() {
        let head = table.span().ok_or(Unfit::NoPlace)?;
        let end = table
            .get_values()
            .into_iter()
            .filter_map(|(_, value)| value.span())
            .map(|value| value.end)
            .fold(head.end, usize::max);
        parts.push(head.start..end);
    }
    for (_, below) in table {
        match below {
            Item::Table(below) => headed_parts(below, parts)?,
            Item::ArrayOfTables(each) => {
                for below in each {
                    headed_parts(below, parts)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn whole_lines(text: &str, part: Range<usize>, with_the_blank_before: bool) -> Range<usize> {
    let line_start = |at: usize| text[..at].rfind('\n').map_or(0, |end| end + 1);
    let mut start = line_start(part.start);
    if with_the_blank_before && start > 0 {
        let before = line_start(start - 1);
        if text[before..start].trim().is_empty() {
            start = before;
        }
    }
    let last = part.end.saturating_sub(1).max(part.start);
    let end = text[last..]
        .find('\n')
        .map_or(text.len(), |at| last + at + 1);
    start..end
}

fn with_its_comma(text: &str, member: Range<usize>) -> Range<usize> {
    let before = text[..member.start].trim_end();
    if before.ends_with(',') {
        return before.len() - 1..member.end;
    }
    let after = &text[member.end..];
    let rest = after.trim_start();
    match rest.strip_prefix(',') {
        Some(rest) => member.start..text.len() - rest.trim_start().len(),
        None => member,
    }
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Unfit, with_table, without_table};

    const PATH: [&str; 2] = ["servers", "own"];

    fn without(text: &str) -> Result<String, Unfit> {
        without_table(text, &PATH)
    }

    #[test]
    fn taking_out_what_was_added_gives_the_text_back() {
        let keys = [
            ("command", json!("sh")),
            ("names", json!(["a", "b", "c", "d"])),
        ];
        for before in [
            "",
            "model = \"m\" # mine\n",
            "# all of it\n[servers.other]\ncommand = \"o\" # it\n",
            "servers = { other = { command = \"o\" } }\n",
            "a = 1\r\n\r\n[b]\r\nc = 2\r\n",
        ] {
            let with = with_table(before, &PATH, &keys).unwrap();
            assert_ne!(with, before);
            assert_eq!(without(&with).unwrap(), before);
            assert_eq!(without(before).unwrap(), before);
        }
    }

    #[test]
    fn only_the_table_and_those_below_it_go_and_the_comments_of_the_next_stay() {
        let text = "a = 1\n\n[servers.own]\ncommand = \"sh\"\n\n[servers.own.env]\nX = \"1\" # x\n\n# the next\n[servers.other]\nb = 2\n";
        assert_eq!(
            without(text).unwrap(),
            "a = 1\n\n# the next\n[servers.other]\nb = 2\n"
        );
    }

    #[test]
    fn an_entry_in_one_line_goes_with_its_comma() {
        for (before, after) in [
            (
                "servers = { own = { a = 1 }, other = { b = 2 } }\n",
                "servers = { other = { b = 2 } }\n",
            ),
            (
                "[servers]\nown = { a = 1 }\nother = { b = 2 }\n",
                "[servers]\nother = { b = 2 }\n",
            ),
        ] {
            assert_eq!(without(before).unwrap(), after);
        }
    }

    #[test]
    fn an_entry_written_as_dotted_keys_is_refused_or_taken_out_whole() {
        let text = "servers.own.a = 1\nservers.own.b = 2\nc = 3\n";
        match without(text) {
            Ok(left) => assert_eq!(left, "c = 3\n"),
            Err(why) => assert!(matches!(why, Unfit::NoPlace), "{why}"),
        }
    }
}
