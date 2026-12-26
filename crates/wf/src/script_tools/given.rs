use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::declaration::Declaration;

const VARIABLE_PREFIX: &str = "INPUT_";
const MOST_BYTES_A_SCRIPT_IS_GIVEN: usize = 100 * 1024;

#[derive(Debug)]
pub(super) struct Given {
    pub(super) json: String,
    pub(super) env: BTreeMap<String, Option<String>>,
}

impl Declaration {
    pub(super) fn given(&self, arguments: &Value) -> Result<Given, String> {
        let nothing = Map::new();
        let given = match arguments {
            Value::Object(given) => given,
            Value::Null => &nothing,
            _ => return Err(String::from("its inputs come as one JSON object")),
        };
        let wrong = self.wrong_in(given);
        if !wrong.is_empty() {
            return Err(wrong.join("; "));
        }
        let json = Value::Object(given.clone()).to_string();
        if json.len() > MOST_BYTES_A_SCRIPT_IS_GIVEN {
            return Err(format!(
                "its inputs are {} bytes together, and a script is given at most {MOST_BYTES_A_SCRIPT_IS_GIVEN}: name a file that holds the long one",
                json.len()
            ));
        }
        let env = self
            .inputs
            .keys()
            .map(|name| (variable(name), given.get(name).map(as_text)))
            .collect();
        Ok(Given { json, env })
    }

    fn wrong_in(&self, given: &Map<String, Value>) -> Vec<String> {
        let declared = self
            .inputs
            .iter()
            .filter_map(|(name, input)| match given.get(name) {
                None if input.optional => None,
                None => Some(format!(
                    "the input {name:?} is missing ({})",
                    input.description
                )),
                Some(value) if !input.kind.takes(value) => Some(format!(
                    "the input {name:?} takes type {}, and was given {}",
                    input.kind.name(),
                    kind_of(value)
                )),
                Some(value) if value.as_str().is_some_and(|text| text.contains('\0')) => Some(
                    format!("the input {name:?} holds a NUL character, which no variable can hold"),
                ),
                Some(_) => None,
            });
        let unknown = given
            .keys()
            .filter(|name| !self.inputs.contains_key(*name))
            .map(|name| format!("there is no input {name:?}: {}", self.names()));
        declared.chain(unknown).collect()
    }

    fn names(&self) -> String {
        let names: Vec<&str> = self.inputs.keys().map(String::as_str).collect();
        match names.as_slice() {
            [] => String::from("this tool takes none"),
            names => format!("the inputs are {}", names.join(", ")),
        }
    }
}

fn variable(input: &str) -> String {
    format!("{VARIABLE_PREFIX}{}", input.to_ascii_uppercase())
}

fn as_text(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(number) if number.is_f64() => "a number that is not an integer",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::declaration::Declaration;

    fn declared() -> Declaration {
        let input = |name: &str, kind: &str, more: &str| {
            format!("[input.{name}]\ntype = \"{kind}\"\ndescription = \"About {name}\"\n{more}\n")
        };
        let text = [
            String::from("description = \"Fold\"\ntime = \"1s\"\n"),
            input("path", "string", ""),
            input("depth", "integer", "optional = true"),
            input("scale", "number", "optional = true"),
            input("deep", "boolean", "optional = true"),
        ];
        Declaration::parse(&text.concat()).unwrap()
    }

    #[test]
    fn each_input_reaches_the_script_as_json_and_as_a_variable_and_one_left_out_is_unset() {
        let path = "a \"b\" 'c' $(d) `e`\n\\";
        let arguments = json!({ "path": path, "depth": -3, "deep": true });
        let given = declared().given(&arguments).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&given.json).unwrap(),
            arguments
        );
        let set: Vec<(&str, Option<&str>)> = given
            .env
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_deref()))
            .collect();
        assert_eq!(
            set,
            [
                ("INPUT_DEEP", Some("true")),
                ("INPUT_DEPTH", Some("-3")),
                ("INPUT_PATH", Some(path)),
                ("INPUT_SCALE", None),
            ]
        );
    }

    #[test]
    fn everything_wrong_with_the_inputs_is_named_at_once() {
        let refused = |arguments: Value| declared().given(&arguments).unwrap_err();
        assert_eq!(
            refused(json!({ "depth": 1.5, "deep": null, "scale": "2", "pth": "x" })),
            "the input \"deep\" takes type boolean, and was given null; the input \"depth\" takes type integer, and was given a number that is not an integer; the input \"path\" is missing (About path); the input \"scale\" takes type number, and was given a string; there is no input \"pth\": the inputs are deep, depth, path, scale"
        );
        for (arguments, said) in [
            (Value::Null, "\"path\" is missing"),
            (json!([]), "one JSON object"),
            (json!({ "path": "a\0b" }), "\"path\" holds a NUL"),
            (json!({ "path": "x".repeat(100 * 1024) }), "bytes together"),
        ] {
            let refused = refused(arguments);
            assert!(refused.contains(said), "{refused}");
        }
    }
}
