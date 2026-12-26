use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use jiff::SignedDuration;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::kept_answers::Patterns;
use crate::tool_answer::ANSWER_LIMIT_BYTES;

const KIB: usize = 1024;
const LARGEST_ANSWER_KIB: usize = ANSWER_LIMIT_BYTES / KIB - 1;
const WRITE_TIME: &str = "write how long it may run, such as time = \"10s\" or \"2m\"";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Declaration {
    pub(crate) description: String,
    pub(crate) inputs: BTreeMap<String, Input>,
    pub(crate) time_limit: Duration,
    pub(crate) answer_kib: usize,
    pub(crate) reads: Vec<String>,
    pub(crate) examples: Vec<Example>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Example {
    #[serde(default)]
    pub(crate) input: Map<String, Value>,
    pub(crate) contains: Option<String>,
    #[serde(default)]
    pub(crate) refused: bool,
    pub(crate) folder: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    #[serde(rename = "type")]
    pub(crate) kind: InputKind,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) optional: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum InputKind {
    String,
    Integer,
    Number,
    Boolean,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    #[serde(default)]
    description: String,
    time: Option<String>,
    size: Option<String>,
    #[serde(default)]
    reads: Vec<String>,
    #[serde(default)]
    input: BTreeMap<String, Input>,
    #[serde(default)]
    example: Vec<Example>,
}

impl InputKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            InputKind::String => "string",
            InputKind::Integer => "integer",
            InputKind::Number => "number",
            InputKind::Boolean => "boolean",
        }
    }

    pub(crate) fn takes(self, value: &Value) -> bool {
        match self {
            InputKind::String => value.is_string(),
            InputKind::Integer => value.is_i64() || value.is_u64(),
            InputKind::Number => value.is_number(),
            InputKind::Boolean => value.is_boolean(),
        }
    }
}

impl Declaration {
    pub(crate) fn parse(text: &str) -> Result<Declaration, String> {
        let written: Written = toml::from_str(text).map_err(|error| unread(text, &error))?;
        if written.description.trim().is_empty() {
            return Err(String::from(
                "it has no description: say in description = \"...\" when to use the tool, which is all a session has to find it by",
            ));
        }
        for (name, input) in &written.input {
            if !is_input_name(name) {
                return Err(format!(
                    "the input {name:?} needs a name of a-z, 0-9 and _ with a letter first, since a script also gets it as a variable"
                ));
            }
            if input.description.trim().is_empty() {
                return Err(format!(
                    "the input {name:?} has no description: say what it is for in description = \"...\" under [input.{name}]"
                ));
            }
        }
        Patterns::new(&written.reads)?;
        for (at, example) in written.example.iter().enumerate() {
            example
                .expects_something()
                .map_err(|why| format!("example {} {why}", at + 1))?;
        }
        Ok(Declaration {
            description: written.description,
            inputs: written.input,
            time_limit: time_limit(written.time.as_deref())?,
            answer_kib: written
                .size
                .as_deref()
                .map_or(Ok(LARGEST_ANSWER_KIB), answer_kib)?,
            reads: written.reads,
            examples: written.example,
        })
    }

    pub(crate) fn answer_bytes(&self) -> usize {
        self.answer_kib * KIB
    }

    pub(crate) fn schema(&self) -> Value {
        let properties: serde_json::Map<String, Value> = self
            .inputs
            .iter()
            .map(|(name, input)| {
                let shown = json!({ "type": input.kind.name(), "description": input.description });
                (name.clone(), shown)
            })
            .collect();
        let required: Vec<&String> = self
            .inputs
            .iter()
            .filter(|(_, input)| !input.optional)
            .map(|(name, _)| name)
            .collect();
        json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        })
    }
}

impl Example {
    fn expects_something(&self) -> Result<(), &'static str> {
        match &self.contains {
            Some(text) if text.trim().is_empty() => Err(
                "would pass with any answer, since its contains is blank: write a part of the answer there",
            ),
            None if !self.refused => Err(
                "says nothing of the answer: write a part of it in contains = \"...\", or refused = true if the call must be refused",
            ),
            _ => Ok(()),
        }
    }
}

fn unread(text: &str, error: &toml::de::Error) -> String {
    let before = error.span().and_then(|span| text.get(..span.start));
    let line = before.map_or(1, |before| before.matches('\n').count() + 1);
    format!("line {line}: {}", error.message())
}

fn is_input_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn time_limit(written: Option<&str>) -> Result<Duration, String> {
    let written = written.ok_or_else(|| format!("it has no time limit: {WRITE_TIME}"))?;
    written
        .parse::<SignedDuration>()
        .ok()
        .filter(SignedDuration::is_positive)
        .map(SignedDuration::unsigned_abs)
        .ok_or_else(|| format!("time = {written:?} is no time limit: {WRITE_TIME}"))
}

fn answer_kib(written: &str) -> Result<usize, String> {
    written
        .strip_suffix('K')
        .and_then(|number| number.parse().ok())
        .filter(|kib| (1..=LARGEST_ANSWER_KIB).contains(kib))
        .ok_or_else(|| {
            format!(
                "size = {written:?} is no size limit: write the most its answer may hold, from \"1K\" to \"{LARGEST_ANSWER_KIB}K\""
            )
        })
}

#[cfg(test)]
mod tests {
    use super::Declaration;

    const WHOLE: &str = "description = \"Find a word\"\ntime = \"10s\"\nsize = \"4K\"\nreads = [\"notes/**\"]\n\n[input.word]\ntype = \"string\"\ndescription = \"The word\"\n\n[[example]]\ninput = { word = \"lamp\" }\ncontains = \"a lamp\"\n";

    #[test]
    fn a_mistake_in_a_declaration_is_named_with_its_fix() {
        let parsed = Declaration::parse(WHOLE).unwrap();
        assert_eq!(parsed.answer_bytes(), 4096);
        for (written, instead, said) in [
            (
                "description = \"Find a word\"\n",
                "",
                "it has no description",
            ),
            ("Find a word", " ", "it has no description"),
            ("time = \"10s\"\n", "", "it has no time limit"),
            ("10s", "10", "write how long it may run"),
            ("10s", "0s", "write how long it may run"),
            ("4K", "4", "from \"1K\" to \"31K\""),
            ("4K", "0K", "from \"1K\" to \"31K\""),
            ("4K", "32K", "from \"1K\" to \"31K\""),
            ("notes/", "/notes/", "\"/notes/**\" in reads cannot be used"),
            ("notes/", "../notes/", "from the top of the checkout"),
            ("notes/", "!notes/", "only adds files"),
            ("notes/", ".git/", "git's own folder"),
            ("notes/", "[notes/", "unclosed character class"),
            ("notes/", "{a,b/c}/", "write one pattern for each choice"),
            ("size", "sise", "line 3: unknown field `sise`"),
            (
                "\"string\"",
                "\"text\"",
                "expected one of `string`, `integer`",
            ),
            ("The word", "", "the input \"word\" has no description"),
            (
                "input.word",
                "input.Word",
                "the input \"Word\" needs a name",
            ),
            (
                "contains = \"a lamp\"",
                "",
                "example 1 says nothing of the answer",
            ),
            ("a lamp", " ", "example 1 would pass with any answer"),
            ("contains", "equals", "line 12: unknown field `equals`"),
            ("input.word", "input.a-b", "the input \"a-b\" needs a name"),
        ] {
            let refused = Declaration::parse(&WHOLE.replacen(written, instead, 1)).unwrap_err();
            assert!(refused.contains(said), "{written} -> {instead}: {refused}");
        }
    }
}
