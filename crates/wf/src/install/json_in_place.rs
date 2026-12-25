use std::ops::Range;

use serde_json::Value;

const DEFAULT_UNIT: &str = "  ";

#[derive(Debug, thiserror::Error)]
pub(super) enum Unfit {
    #[error("it is not JSON")]
    NotJson(#[source] serde_json::Error),
    #[error("{} is not an object", if at.is_empty() { "its top" } else { at })]
    NotAnObject { at: String },
    #[error("it holds the key {key:?} twice")]
    Twice { key: String },
}

pub(super) fn value_at(text: &str, path: &[&str]) -> Result<Option<Value>, Unfit> {
    let text = filled(text);
    let spot = Spot::of(&text, path)?;
    spot.member()
        .map(|member| parsed(&text[member.value.clone()]))
        .transpose()
}

pub(super) fn with(text: &str, path: &[&str], value: &Value) -> Result<String, Unfit> {
    let mut text = filled(text);
    let spot = Spot::of(&text, path)?;
    let (place, written) = if let Some(member) = spot.member() {
        let style = spot.style_beside(&text, member);
        (member.value.clone(), style.write(value))
    } else {
        spot.addition(&text, path, value)
    };
    text.replace_range(place, &written);
    Ok(text)
}

#[cfg(test)]
pub(super) fn without(text: &str, path: &[&str]) -> Result<String, Unfit> {
    let mut text = filled(text);
    let spot = Spot::of(&text, path)?;
    let Some(at) = spot.found else {
        return Ok(text);
    };
    let members = &spot.object.members;
    let gone = match (at.checked_sub(1), members.get(at + 1)) {
        (_, Some(next)) => members[at].key_start..next.key_start,
        (Some(before), None) => members[before].value.end..members[at].value.end,
        (None, None) => spot.object.inside(),
    };
    text.replace_range(gone, "");
    Ok(text)
}

fn filled(text: &str) -> String {
    if text.trim().is_empty() {
        format!("{{}}{}", newline_of(text))
    } else {
        text.to_owned()
    }
}

fn parsed(text: &str) -> Result<Value, Unfit> {
    serde_json::from_str(text).map_err(Unfit::NotJson)
}

struct Member {
    key: String,
    key_start: usize,
    gap: String,
    value: Range<usize>,
}

struct Object {
    open: usize,
    members: Vec<Member>,
    close: usize,
}

impl Object {
    fn in_valid_json(text: &str, open: usize) -> Result<Object, Unfit> {
        let mut members = Vec::new();
        let mut at = after_space(text, open + 1);
        while text.as_bytes().get(at) == Some(&b'"') {
            let key_start = at;
            let key_end = value_end(text, key_start);
            let after_colon = after_space(text, key_end) + 1;
            let start = after_space(text, after_colon);
            let end = value_end(text, start);
            members.push(Member {
                key: serde_json::from_str(&text[key_start..key_end]).map_err(Unfit::NotJson)?,
                key_start,
                gap: text[after_colon..start].to_owned(),
                value: start..end,
            });
            at = after_space(text, end);
            if text.as_bytes().get(at) == Some(&b',') {
                at = after_space(text, at + 1);
            }
        }
        Ok(Object {
            open,
            members,
            close: at,
        })
    }

    fn inside(&self) -> Range<usize> {
        self.open + 1..self.close
    }
}

struct Spot {
    object: Object,
    found: Option<usize>,
    depth: usize,
    gap: String,
    on_one_line: bool,
}

impl Spot {
    fn of(text: &str, path: &[&str]) -> Result<Spot, Unfit> {
        parsed(text)?;
        let mut open = after_space(text, 0);
        let mut gap = String::from(" ");
        let mut on_one_line = false;
        for (depth, key) in path.iter().enumerate() {
            if text.as_bytes().get(open) != Some(&b'{') {
                return Err(Unfit::NotAnObject {
                    at: path[..depth].join("."),
                });
            }
            let object = Object::in_valid_json(text, open)?;
            if let Some(first) = object.members.first().filter(|_| depth == 0) {
                on_one_line = !space_before(text, first.key_start).contains('\n');
            }
            let mut named = (0..object.members.len()).filter(|at| object.members[*at].key == *key);
            let found = named.next();
            if named.next().is_some() {
                return Err(Unfit::Twice {
                    key: (*key).to_owned(),
                });
            }
            if let Some(near) = found
                .and_then(|at| object.members.get(at))
                .or(object.members.last())
                .filter(|near| !near.gap.contains('\n'))
            {
                gap.clone_from(&near.gap);
            }
            match found {
                Some(at) if depth + 1 < path.len() => open = object.members[at].value.start,
                _ => {
                    return Ok(Spot {
                        object,
                        found,
                        depth,
                        gap,
                        on_one_line,
                    });
                }
            }
        }
        Err(Unfit::NotAnObject { at: path.join(".") })
    }

    fn member(&self) -> Option<&Member> {
        self.object.members.get(self.found?)
    }

    fn style_beside(&self, text: &str, member: &Member) -> Style {
        let lead = space_before(text, member.key_start);
        let lines = lead.rsplit_once('\n').map(|(_, indent)| {
            let closing = space_before(text, self.object.close)
                .rsplit_once('\n')
                .map_or_else(
                    || line_indent(text, self.object.open),
                    |(_, closing)| closing,
                );
            Lines {
                newline: newline_of(lead),
                indent: indent.to_owned(),
                unit: indent
                    .strip_prefix(closing)
                    .unwrap_or(DEFAULT_UNIT)
                    .to_owned(),
            }
        });
        Style {
            gap: self.gap.clone(),
            lines,
        }
    }

    fn addition(&self, text: &str, path: &[&str], value: &Value) -> (Range<usize>, String) {
        let value = path[self.depth + 1..]
            .iter()
            .rev()
            .fold(value.clone(), |inner, key| {
                Value::Object([((*key).to_owned(), inner)].into_iter().collect())
            });
        let key = path[self.depth];
        if let Some(last) = self.object.members.last() {
            let style = self.style_beside(text, last);
            let lead = match &style.lines {
                Some(lines) => format!("{}{}", lines.newline, lines.indent),
                None if self.object.members.len() > 1 => {
                    space_before(text, last.key_start).to_owned()
                }
                None => self.gap.clone(),
            };
            let end = last.value.end;
            return (end..end, format!(",{lead}{}", style.member(key, &value)));
        }
        let closing = line_indent(text, self.object.open);
        let lines = (!self.on_one_line).then(|| {
            let unit = self.unit_of_the_file(text);
            Lines {
                newline: newline_of(text),
                indent: format!("{closing}{unit}"),
                unit,
            }
        });
        let style = Style {
            gap: self.gap.clone(),
            lines,
        };
        let member = style.member(key, &value);
        let written = match &style.lines {
            Some(Lines {
                newline, indent, ..
            }) => format!("{newline}{indent}{member}{newline}{closing}"),
            None => member,
        };
        (self.object.inside(), written)
    }

    fn unit_of_the_file(&self, text: &str) -> String {
        let root = after_space(text, 0);
        let first = after_space(text, root + 1);
        if self.object.open == root {
            DEFAULT_UNIT.to_owned()
        } else {
            line_indent(text, first)
                .strip_prefix(line_indent(text, root))
                .unwrap_or(DEFAULT_UNIT)
                .to_owned()
        }
    }
}

struct Lines {
    newline: &'static str,
    indent: String,
    unit: String,
}

struct Style {
    gap: String,
    lines: Option<Lines>,
}

impl Style {
    fn member(&self, key: &str, value: &Value) -> String {
        format!("{}:{}{}", Value::from(key), self.gap, self.write(value))
    }

    fn write(&self, value: &Value) -> String {
        let (open, items, close): (_, Vec<String>, _) = match value {
            Value::Array(items) if !items.is_empty() => {
                let within = self.deeper();
                let items = items.iter().map(|item| within.write(item));
                ('[', items.collect(), ']')
            }
            Value::Object(members) if !members.is_empty() => {
                let within = self.deeper();
                let members = members.iter().map(|(key, held)| within.member(key, held));
                ('{', members.collect(), '}')
            }
            plain => return plain.to_string(),
        };
        match &self.lines {
            Some(Lines {
                newline,
                indent,
                unit,
            }) => {
                let between = format!(",{newline}{indent}{unit}");
                format!(
                    "{open}{newline}{indent}{unit}{}{newline}{indent}{close}",
                    items.join(&between)
                )
            }
            None => format!("{open}{}{close}", items.join(&format!(",{}", self.gap))),
        }
    }

    fn deeper(&self) -> Style {
        Style {
            gap: self.gap.clone(),
            lines: self.lines.as_ref().map(|lines| Lines {
                newline: lines.newline,
                indent: format!("{}{}", lines.indent, lines.unit),
                unit: lines.unit.clone(),
            }),
        }
    }
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn after_space(text: &str, at: usize) -> usize {
    let rest = text.get(at..).unwrap_or_default();
    text.len() - rest.trim_start_matches(is_space).len()
}

fn space_before(text: &str, at: usize) -> &str {
    let before = &text[..at];
    &before[before.trim_end_matches(is_space).len()..]
}

fn line_indent(text: &str, at: usize) -> &str {
    let line = &text[text[..at].rfind('\n').map_or(0, |end| end + 1)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

pub(super) fn newline_of(text: &str) -> &'static str {
    match text.split_once('\n') {
        Some((line, _)) if line.ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

fn value_end(text: &str, start: usize) -> usize {
    let mut depth = 0_usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, byte) in text.as_bytes()[start..].iter().enumerate() {
        let at = start + offset;
        if in_string {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => {
                    in_string = false;
                    if depth == 0 {
                        return at + 1;
                    }
                }
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' if depth > 1 => depth -= 1,
            b'}' | b']' if depth == 1 => return at + 1,
            b'}' | b']' | b',' | b':' | b' ' | b'\t' | b'\r' | b'\n' if depth == 0 => return at,
            _ => {}
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Unfit, value_at, with, without};

    const PATH: [&str; 2] = ["servers", "own"];

    fn entry() -> Value {
        json!({"command": "sh", "args": ["-c", "a \"b\""]})
    }

    fn added_and_taken_out(before: &str, after: &str) {
        let written = with(before, &PATH, &entry()).unwrap();
        assert_eq!(written, after);
        assert_eq!(value_at(&written, &PATH).unwrap(), Some(entry()));
        assert_eq!(with(&written, &PATH, &entry()).unwrap(), written);
        assert_eq!(without(&written, &PATH).unwrap(), before);
    }

    #[test]
    fn an_entry_is_added_in_the_style_around_it_and_taking_it_out_gives_the_first_file() {
        let tabs = "{\n\t\"servers\": {\n\t\t\"a\": {\n\t\t\t\"args\": [\"-y\", \"}\\\"{\"]\n\t\t},\n\n\t\t\"b\": { \"command\":\"b\" }\n\t},\n\t\"n\": 1.0e2\n}";
        let own = ",\n\t\t\"own\": {\n\t\t\t\"command\": \"sh\",\n\t\t\t\"args\": [\n\t\t\t\t\"-c\",\n\t\t\t\t\"a \\\"b\\\"\"\n\t\t\t]\n\t\t}";
        let last = "{ \"command\":\"b\" }";
        added_and_taken_out(tabs, &tabs.replace(last, &format!("{last}{own}")));
        let windows = |text: &str| text.replace('\n', "\r\n");
        added_and_taken_out(
            &windows(tabs),
            &windows(&tabs.replace(last, &format!("{last}{own}"))),
        );
        added_and_taken_out(
            r#"{"servers":{"a":{"x":[1,2]}}}"#,
            r#"{"servers":{"a":{"x":[1,2]},"own":{"command":"sh","args":["-c","a \"b\""]}}}"#,
        );
        added_and_taken_out(
            "{ \"servers\": { \"a\": 1 } }\n",
            "{ \"servers\": { \"a\": 1, \"own\": {\"command\": \"sh\", \"args\": [\"-c\", \"a \\\"b\\\"\"]} } }\n",
        );
        added_and_taken_out(
            "{\n    \"servers\": {}\n}\n",
            "{\n    \"servers\": {\n        \"own\": {\n            \"command\": \"sh\",\n            \"args\": [\n                \"-c\",\n                \"a \\\"b\\\"\"\n            ]\n        }\n    }\n}\n",
        );
    }

    #[test]
    fn a_missing_parent_is_made_beside_what_is_there() {
        let written = with("{\n\t\"other\": 1\n}\n", &["servers", "own"], &json!(true)).unwrap();
        assert_eq!(
            written,
            "{\n\t\"other\": 1,\n\t\"servers\": {\n\t\t\"own\": true\n\t}\n}\n"
        );
    }

    #[test]
    fn an_entry_is_replaced_where_it_stands_and_can_be_taken_out_from_before_another() {
        let before = "{\n  \"servers\": {\n    \"own\" : [1,\n 2],\n    \"a\": [1, 2]\n  }\n}";
        assert_eq!(
            with(before, &PATH, &json!({"x": 1})).unwrap(),
            before.replace("[1,\n 2]", "{\n      \"x\": 1\n    }")
        );
        assert_eq!(
            without(before, &PATH).unwrap(),
            before.replace("\"own\" : [1,\n 2],\n    ", "")
        );
    }

    #[test]
    fn a_blank_file_gets_an_object_with_its_own_line_ends() {
        let made = "{\n  \"servers\": {\n    \"own\": 1\n  }\n}\n";
        for blank in ["", " \n", "{}\n"] {
            assert_eq!(with(blank, &PATH, &json!(1)).unwrap(), made, "{blank:?}");
        }
        assert_eq!(
            with("\r\n", &PATH, &json!(1)).unwrap(),
            made.replace('\n', "\r\n")
        );
    }

    #[test]
    fn a_key_twice_on_the_way_is_refused_and_one_elsewhere_is_kept() {
        for (text, twice) in [
            (r#"{"servers": {}, "servers": {}}"#, "servers"),
            (r#"{"servers": {"own": 1, "\u006fwn": 2}}"#, "own"),
        ] {
            for refused in [
                with(text, &PATH, &json!(1)).unwrap_err(),
                value_at(text, &PATH).unwrap_err(),
            ] {
                assert!(
                    matches!(&refused, Unfit::Twice { key } if key == twice),
                    "{refused:?}"
                );
            }
        }
        assert_eq!(
            with(
                r#"{"n": 1, "n": 2, "servers": {"a": 1, "a": 2}}"#,
                &PATH,
                &json!(1)
            )
            .unwrap(),
            r#"{"n": 1, "n": 2, "servers": {"a": 1, "a": 2, "own": 1}}"#
        );
    }

    #[test]
    fn what_is_not_json_or_not_an_object_on_the_way_is_refused() {
        let refused = |text: &str| with(text, &PATH, &json!(1)).unwrap_err().to_string();
        assert_eq!(refused("{ nope"), "it is not JSON");
        assert_eq!(refused("{} {}"), "it is not JSON");
        assert_eq!(refused("[]"), "its top is not an object");
        assert_eq!(refused(r#"{"servers": [1]}"#), "servers is not an object");
    }
}
