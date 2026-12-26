use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use super::expression::{self, OPENS};
use super::text;

const MOST_VALUES: usize = 256;
const MOST_CELLS: usize = 4096;
const CHANGES_THE_CELLS: &[&str] = &["include", "exclude"];

fn below<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(value, |at, name| at.get(name))
}

fn axes(matrix: &Map<String, Value>) -> impl Iterator<Item = (&String, &Value)> {
    matrix
        .iter()
        .filter(|(name, _)| !CHANGES_THE_CELLS.contains(&name.as_str()))
}

fn listed<'a>(matrix: &'a Map<String, Value>, under: &str) -> impl Iterator<Item = &'a Value> {
    matrix
        .get(under)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn included(matrix: &Map<String, Value>) -> impl Iterator<Item = &Value> {
    listed(matrix, "include")
}

fn cells(matrix: &Map<String, Value>) -> Vec<Map<String, Value>> {
    let mut cells = Vec::new();
    for (at, (name, value)) in axes(matrix).enumerate() {
        if at == 0 {
            cells.push(Map::new());
        }
        let items = match value {
            Value::Array(items) => items.as_slice(),
            unread => std::slice::from_ref(unread),
        };
        cells = cells
            .iter()
            .flat_map(|cell| {
                items.iter().map(move |item| {
                    let mut cell = cell.clone();
                    cell.insert(name.clone(), item.clone());
                    cell
                })
            })
            .take(MOST_CELLS)
            .collect();
    }
    let agrees = |cell: &Map<String, Value>, name: &String, value: &Value| {
        cell.get(name).is_some_and(|own| own == value)
    };
    for excluded in listed(matrix, "exclude").filter_map(Value::as_object) {
        cells.retain(|cell| {
            !excluded
                .iter()
                .all(|(name, value)| agrees(cell, name, value))
        });
    }
    let of_the_axes = cells.len();
    for extra in included(matrix).filter_map(Value::as_object) {
        let mut is_placed = false;
        for cell in &mut cells[..of_the_axes] {
            let fits = extra
                .iter()
                .all(|(name, value)| !matrix.contains_key(name) || agrees(cell, name, value));
            if fits {
                cell.extend(extra.clone());
                is_placed = true;
            }
        }
        if !is_placed {
            cells.push(extra.clone());
        }
    }
    cells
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

type Filling = BTreeMap<String, String>;

fn fillings(names: &BTreeSet<&str>, matrices: &[Value]) -> Vec<Filling> {
    let mut all = vec![Filling::new()];
    for (at, matrix) in matrices.iter().enumerate() {
        let Value::Object(of_names) = matrix else {
            continue;
        };
        let is_from_here = |name: &str| {
            let nearest = matrices
                .iter()
                .rposition(|matrix| !values_in(matrix, name).is_empty());
            nearest == Some(at)
        };
        let from_here: Vec<&str> = names
            .iter()
            .copied()
            .filter(|name| is_from_here(name))
            .collect();
        let when_missing = |name: &str| {
            let is_computed = values_in(matrix, name)
                .iter()
                .any(|value| value.contains(OPENS));
            (!is_computed).then(String::new)
        };
        let each: BTreeSet<Filling> = cells(of_names)
            .into_iter()
            .map(|cell| {
                let cell = Value::Object(cell);
                let value_of = |name: &str| {
                    let path: Vec<&str> = name.split('.').collect();
                    let value = below(&cell, &path).and_then(said);
                    Some((name.to_owned(), value.or_else(|| when_missing(name))?))
                };
                from_here.iter().filter_map(|name| value_of(name)).collect()
            })
            .collect();
        if !each.is_empty() {
            all = all
                .iter()
                .flat_map(|outer| {
                    each.iter().map(move |inner| {
                        let mut both = outer.clone();
                        both.extend(inner.clone());
                        both
                    })
                })
                .take(MOST_CELLS)
                .collect();
        }
    }
    all
}

pub fn filled_in_together<const N: usize>(
    texts: [&str; N],
    matrices: &[Value],
) -> BTreeSet<[String; N]> {
    let names: BTreeSet<&str> = texts
        .iter()
        .flat_map(|text| expression::all_in(text))
        .filter_map(|name| name.strip_prefix("matrix."))
        .collect();
    fillings(&names, matrices)
        .iter()
        .map(|filling| {
            texts.map(|text| {
                expression::filled(text, |name| {
                    filling.get(name.strip_prefix("matrix.")?).cloned()
                })
            })
        })
        .collect()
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
    use std::collections::BTreeSet;

    use serde_json::json;

    use super::{each_value_filled_in, filled_in_together, name_of_each, values};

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
    fn texts_are_filled_in_together_with_the_values_of_one_cell() {
        let both = ["${{ matrix.at }}", "${{ matrix.at }} ${{ matrix.do }}"];
        let table = [
            (
                json!({"at": ["a", "b"], "do": [1, 2], "exclude": [{"at": "a", "do": 2}]}),
                vec![["a", "a 1"], ["b", "b 1"], ["b", "b 2"]],
            ),
            (
                json!({"include": [{"at": "a", "do": 1}, {"at": "b", "do": 2}]}),
                vec![["a", "a 1"], ["b", "b 2"]],
            ),
            (
                json!({"at": ["a", "b"], "include": [{"at": "a", "do": 1}, {"at": "c", "do": 3}]}),
                vec![["a", "a 1"], ["b", "b "], ["c", "c 3"]],
            ),
            (
                json!({"at": ["a"], "include": "${{ fromJSON(x) }}"}),
                vec![["a", "a ${{ matrix.do }}"]],
            ),
            (json!("${{ fromJSON(x) }}"), vec![both]),
            (
                json!({"at": ["a"], "do": "${{ fromJSON(x) }}"}),
                vec![["a", "a ${{ fromJSON(x) }}"]],
            ),
        ];
        for (matrix, expected) in table {
            let found = filled_in_together(both, std::slice::from_ref(&matrix));
            let found: Vec<[&str; 2]> = found
                .iter()
                .map(|[one, other]| [one.as_str(), other.as_str()])
                .collect();
            assert_eq!(found, expected, "{matrix}");
        }
        let nested = [json!({"at": ["a"]}), json!({"do": [1, 2]})];
        assert_eq!(filled_in_together(both, &nested).len(), 2);
        let computed = [json!({"at": "${{ fromJSON(x) }}"})];
        assert_eq!(
            filled_in_together(["${{ matrix.at.name }}"], &computed),
            BTreeSet::from([[String::from("${{ matrix.at.name }}")]])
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
