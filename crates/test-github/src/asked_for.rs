use std::iter::Peekable;
use std::str::SplitWhitespace;

use serde_json::Value;

const ON_A_TYPE: &str = "...on";

enum Asked {
    Field { key: String, within: Vec<Asked> },
    OnType { name: String, within: Vec<Asked> },
}

fn without_arguments(query: &str) -> String {
    let mut depth = 0_usize;
    let mut fields = String::new();
    for c in query.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            '{' | '}' => fields.extend([' ', c, ' ']),
            _ => fields.push(c),
        }
    }
    fields
}

fn selection(words: &mut Peekable<SplitWhitespace<'_>>) -> Vec<Asked> {
    if words.next_if_eq(&"{").is_none() {
        return Vec::new();
    }
    let mut asked = Vec::new();
    while let Some(word) = words.next().filter(|word| *word != "}") {
        asked.push(if word == ON_A_TYPE {
            Asked::OnType {
                name: words.next().unwrap_or_default().to_owned(),
                within: selection(words),
            }
        } else {
            let (key, _) = word.split_once(':').unwrap_or((word, ""));
            Asked::Field {
                key: key.to_owned(),
                within: selection(words),
            }
        });
    }
    asked
}

fn objects(value: &Value) -> Vec<&Value> {
    match value {
        Value::Null => Vec::new(),
        Value::Array(items) => items.iter().flat_map(objects).collect(),
        one => vec![one],
    }
}

fn look(asked: &[Asked], given: &[&Value], path: &str, lacking: &mut Vec<String>) {
    for part in asked {
        let (at, within, found) = match part {
            Asked::Field { key, within } => {
                let at = format!("{path}.{key}");
                let values: Vec<&Value> = given.iter().filter_map(|one| one.get(key)).collect();
                if values.len() < given.len() {
                    lacking.push(at);
                    continue;
                }
                let found = values.into_iter().flat_map(objects).collect();
                (at, within, found)
            }
            Asked::OnType { name, within } => {
                let of_the_type = |one: &&Value| one["__typename"] == name.as_str();
                let found: Vec<&Value> = given.iter().copied().filter(of_the_type).collect();
                (format!("{path}({name})"), within, found)
            }
        };
        if within.is_empty() {
            continue;
        }
        if found.is_empty() {
            lacking.push(at);
        } else {
            look(within, &found, &at, lacking);
        }
    }
}

pub fn fields_lacking(query: &str, answer: &Value) -> Vec<String> {
    let fields = without_arguments(query);
    let mut words = fields.split_whitespace().peekable();
    while words.next_if(|word| *word != "{").is_some() {}
    let asked = selection(&mut words);
    let mut lacking = Vec::new();
    if asked.is_empty() {
        lacking.push(String::from("data"));
    }
    look(&asked, &[&answer["data"]], "data", &mut lacking);
    lacking
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const QUERY: &str = "query=query Lamps($n:Int!){lamp(number:$n){id first:bulbs(first:1){nodes{__typename watts ...on Led{color}}} owner{login}}}";

    #[test]
    fn each_field_a_query_asks_for_and_an_answer_lacks_is_named_by_its_path() {
        let led = json!({"__typename": "Led", "watts": 4, "color": null});
        let old = json!({"__typename": "Old", "watts": 60});
        let answer = |nodes: Value, owner: Value| json!({"data": {"lamp": {"id": 1, "first": {"nodes": nodes}, "owner": owner}}});
        let ada = json!({"login": "ada"});
        for (answer, lacking) in [
            (answer(json!([led, old]), ada.clone()), vec![]),
            (
                answer(json!([led, {"__typename": "Led"}]), json!({})),
                vec![
                    "data.lamp.first.nodes.watts",
                    "data.lamp.first.nodes(Led).color",
                    "data.lamp.owner.login",
                ],
            ),
            (
                answer(json!([old]), Value::Null),
                vec!["data.lamp.first.nodes(Led)", "data.lamp.owner"],
            ),
            (answer(json!([]), ada), vec!["data.lamp.first.nodes"]),
            (json!({"data": {}}), vec!["data.lamp"]),
        ] {
            assert_eq!(fields_lacking(QUERY, &answer), lacking, "{answer}");
        }
    }
}
