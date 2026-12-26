use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use jiff::SignedDuration;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use toml::Spanned;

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
    description: Option<Spanned<String>>,
    time: Option<Spanned<String>>,
    size: Option<Spanned<String>>,
    reads: Option<Spanned<Vec<String>>>,
    #[serde(default)]
    input: BTreeMap<Spanned<String>, Input>,
    #[serde(default)]
    example: Vec<Spanned<Example>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Wrong {
    pub(crate) at: Option<usize>,
    pub(crate) why: String,
}

impl Wrong {
    fn here<T>(written: &Spanned<T>, why: impl Into<String>) -> Wrong {
        Wrong {
            at: Some(written.span().start),
            why: why.into(),
        }
    }

    fn missing(why: impl Into<String>) -> Wrong {
        Wrong {
            at: None,
            why: why.into(),
        }
    }
}

impl From<toml::de::Error> for Wrong {
    fn from(error: toml::de::Error) -> Wrong {
        Wrong {
            at: Some(error.span().map_or(0, |span| span.start)),
            why: error.message().to_owned(),
        }
    }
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
        let read = toml::Deserializer::parse(text).map_err(Wrong::from);
        read.and_then(Declaration::read)
            .map_err(|Wrong { at, why }| {
                let before = at.map(|at| text.get(..at).unwrap_or_default());
                before.map_or(why.clone(), |before| {
                    format!("line {}: {why}", before.matches('\n').count() + 1)
                })
            })
    }

    pub(crate) fn read<'d>(
        from: impl Deserializer<'d, Error = toml::de::Error>,
    ) -> Result<Declaration, Wrong> {
        let written = Written::deserialize(from)?;
        let description = described(written.description.as_ref())?;
        for (name, input) in &written.input {
            if !is_input_name(name.get_ref()) {
                return Err(Wrong::here(
                    name,
                    format!(
                        "the input {:?} needs a name of a-z, 0-9 and _ with a letter first, since a script also gets it as a variable",
                        name.get_ref()
                    ),
                ));
            }
            if input.description.trim().is_empty() {
                return Err(Wrong::here(
                    name,
                    format!(
                        "the input {0:?} has no description: say what it is for in description = \"...\" beside its type",
                        name.get_ref()
                    ),
                ));
            }
        }
        if let Some(reads) = &written.reads {
            Patterns::new(reads.get_ref()).map_err(|why| Wrong::here(reads, why))?;
        }
        for (at, example) in written.example.iter().enumerate() {
            example
                .get_ref()
                .expects_something()
                .map_err(|why| Wrong::here(example, format!("example {} {why}", at + 1)))?;
        }
        Ok(Declaration {
            description,
            time_limit: time_limit(written.time.as_ref())?,
            answer_kib: written
                .size
                .as_ref()
                .map_or(Ok(LARGEST_ANSWER_KIB), answer_kib)?,
            inputs: written
                .input
                .into_iter()
                .map(|(name, input)| (name.into_inner(), input))
                .collect(),
            reads: written.reads.map(Spanned::into_inner).unwrap_or_default(),
            examples: written
                .example
                .into_iter()
                .map(Spanned::into_inner)
                .collect(),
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

fn described(written: Option<&Spanned<String>>) -> Result<String, Wrong> {
    const WHY: &str = "it has no description: say in description = \"...\" when to use the tool, which is all a session has to find it by";
    let written = written.ok_or_else(|| Wrong::missing(WHY))?;
    match written.get_ref().trim().is_empty() {
        true => Err(Wrong::here(written, WHY)),
        false => Ok(written.get_ref().clone()),
    }
}

fn is_input_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn time_limit(written: Option<&Spanned<String>>) -> Result<Duration, Wrong> {
    let written =
        written.ok_or_else(|| Wrong::missing(format!("it has no time limit: {WRITE_TIME}")))?;
    let limit = written.get_ref().parse::<SignedDuration>().ok();
    limit
        .filter(SignedDuration::is_positive)
        .map(SignedDuration::unsigned_abs)
        .ok_or_else(|| {
            let why = format!(
                "time = {:?} is no time limit: {WRITE_TIME}",
                written.get_ref()
            );
            Wrong::here(written, why)
        })
}

fn answer_kib(written: &Spanned<String>) -> Result<usize, Wrong> {
    let number = written.get_ref().strip_suffix('K');
    number
        .and_then(|number| number.parse().ok())
        .filter(|kib| (1..=LARGEST_ANSWER_KIB).contains(kib))
        .ok_or_else(|| {
            let why = format!(
                "size = {:?} is no size limit: write the most its answer may hold, from \"1K\" to \"{LARGEST_ANSWER_KIB}K\"",
                written.get_ref()
            );
            Wrong::here(written, why)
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
