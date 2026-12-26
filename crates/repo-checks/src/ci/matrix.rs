use std::collections::BTreeSet;

use serde_json::{Map, Value};

use super::expression::{self, OPENS};
use super::text;

const MOST_VALUES: usize = 256;
const CHANGES_THE_CELLS: &[&str] = &["include", "exclude"];

fn below<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(value, |at, name| at.get(name))
}

fn axes(matrix: &Map<String, Value>) -> impl Iterator<Item = (&String, &Value)> {
    matrix
        .iter()
        .filter(|(name, _)| !CHANGES_THE_CELLS.contains(&name.as_str()))
}

fn included(matrix: &Map<String, Value>) -> impl Iterator<Item = &Value> {
    matrix
        .get("include")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn said(value: &Value) -> Option<String> {
    match value {
        Value::Array(parts) => Some(parts.iter().filter_map(text).collect::<Vec<_>>().join(", ")),
        value => text(value),
    }
}

fn values_in(matrix: &Value, name: &str) -> Vec<String> {
    let path: Vec<&str> = name.split('.').collect();
    let Some((axis, within)) = path.split_first() else {
        return Vec::new();
    };
    let matrix = match matrix {
        Value::Object(matrix) => matrix,
        unread => return said(unread).into_iter().collect(),
    };
    let mut values = Vec::new();
    match matrix.get(*axis) {
        Some(Value::Array(items)) => {
            values.extend(items.iter().filter_map(|item| below(item, within)));
        }
        Some(unread) => values.push(unread),
        None => {}
    }
    values.extend(included(matrix).filter_map(|cell| below(cell, &path)));
    if let Some(unread @ Value::String(_)) = matrix.get("include") {
        values.push(unread);
    }
    let mut seen = BTreeSet::new();
    values
        .into_iter()
        .filter_map(said)
        .filter(|value| seen.insert(value.clone()))
        .collect()
}

pub fn values(matrices: &[Value], name: &str) -> Vec<String> {
    matrices
        .iter()
        .rev()
        .map(|matrix| values_in(matrix, name))
        .find(|values| !values.is_empty())
        .unwrap_or_default()
}

pub fn each_value_filled_in(text: &str, matrices: &[Value]) -> Vec<String> {
    let mut done = Vec::new();
    let mut open = vec![text.to_owned()];
    let mut filled_in = 0;
    while let Some(text) = open.pop() {
        let found = expression::next(&text).and_then(|(at, name)| {
            let values = values(matrices, name.strip_prefix("matrix.")?);
            Some((at, values)).filter(|(_, values)| !values.is_empty())
        });
        filled_in += 1;
        match found {
            Some((at, values)) if filled_in < MOST_VALUES => {
                for value in values.iter().rev() {
                    let next = format!("{}{value}{}", &text[..at.start], &text[at.end..]);
                    if value.contains(OPENS) {
                        done.push(next);
                    } else {
                        open.push(next);
                    }
                }
            }
            _ => done.push(text),
        }
    }
    done
}

pub fn name_of_each(name: &str, is_an_expression: bool, matrix: &Value) -> String {
    if is_an_expression {
        return name.to_owned();
    }
    let keys: Vec<&str> = match matrix {
        Value::Object(matrix) => {
            let of_axes: Vec<&str> = axes(matrix).map(|(name, _)| name.as_str()).collect();
            if of_axes.is_empty() {
                let mut seen = BTreeSet::new();
                included(matrix)
                    .filter_map(Value::as_object)
                    .flat_map(Map::keys)
                    .map(String::as_str)
                    .filter(|key| seen.insert(*key))
                    .collect()
            } else {
                of_axes
            }
        }
        _ => Vec::new(),
    };
    let keys = if keys.is_empty() { vec!["*"] } else { keys };
    let values: Vec<String> = keys
        .iter()
        .map(|key| format!("${{{{ matrix.{key} }}}}"))
        .collect();
    format!("{name} ({})", values.join(", "))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{each_value_filled_in, name_of_each, values};

    #[test]
    fn a_value_is_found_on_its_axis_and_in_what_is_included() {
        let matrix = json!({
            "os": ["a", ["self-hosted", "b"]],
            "at": [{"node": 18}, {"node": 20}],
            "include": [{"os": "c"}, {"os": "a", "extra": true}],
        });
        let table: [(&str, &[&str]); 4] = [
            ("os", &["a", "self-hosted, b", "c"]),
            ("at.node", &["18", "20"]),
            ("extra", &["true"]),
            ("none", &[]),
        ];
        for (name, found) in table {
            assert_eq!(values(std::slice::from_ref(&matrix), name), found, "{name}");
        }
        assert_eq!(
            each_value_filled_in("${{ matrix.at.node }}-${{ matrix.extra }}", &[matrix]),
            ["18-true", "20-true"]
        );
        let endless = json!({"a": ["${{ matrix.a }}"]});
        assert_eq!(
            each_value_filled_in("${{ matrix.a }}", &[endless]),
            ["${{ matrix.a }}"]
        );
    }

    #[test]
    fn a_job_is_named_after_its_values_as_github_names_it() {
        let matrix = json!({"os": ["a"], "node": [1], "exclude": [], "include": []});
        let of_both = "t (${{ matrix.os }}, ${{ matrix.node }})";
        assert_eq!(name_of_each("t", false, &matrix), of_both);
        assert_eq!(
            name_of_each("on ${{ matrix.os }}", true, &matrix),
            "on ${{ matrix.os }}"
        );
        let included = json!({"include": [{"os": "a"}]});
        assert_eq!(name_of_each("t", false, &included), "t (${{ matrix.os }})");
        assert_eq!(
            name_of_each("t", false, &json!("${{ fromJSON(x) }}")),
            "t (${{ matrix.* }})"
        );
    }
}
