use std::io::ErrorKind;
use std::path::Path;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const GIVEN_FILE: &str = "given.json";

const NO_SESSION: &str = "the journal holds no session step of the attempt";
const SYNTHETIC: &str = "the case is synthetic, so no session was given it";
const NO_BUILD: &str = "the journal names no wf build for the session step";
const NOT_SAVED: &str = "the state directory holds no saved file of the prompt that was sent";
const NOT_THIS_PROMPT: &str = "the saved file of the sent prompt does not begin with the journaled prompt, so it may belong to another session";
const RULES_NOT_JOURNALED: &str = "ground rules are not journaled apart from the prompt: any the session was given are in its text";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Known(Value),
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Given {
    pub prompt: Field,
    pub sent_prompt: Field,
    pub ground_rules: Field,
    pub read_first: Field,
    pub may_run: Field,
    pub may_start: Field,
    pub time_limit: Field,
    pub worker: Field,
    pub provider: Field,
    pub wf_build: Field,
}

pub(crate) struct Began<'a> {
    pub(crate) input: Map<String, Value>,
    pub(crate) build: Option<String>,
    pub(crate) sent_prompt: &'a Path,
}

impl Field {
    fn unknown(why: &str) -> Field {
        Field::Unknown(why.to_owned())
    }

    fn journaled(input: &Map<String, Value>, name: &str) -> Field {
        match input.get(name) {
            Some(value) => Field::Known(value.clone()),
            None => Field::Unknown(format!("the journaled session step holds no {name}")),
        }
    }

    pub(crate) fn known(&self) -> Option<&Value> {
        match self {
            Field::Known(value) => Some(value),
            Field::Unknown(_) => None,
        }
    }

    fn in_words(&self) -> String {
        match self {
            Field::Known(Value::String(text)) => text.clone(),
            Field::Known(value) => format!("{value:#}"),
            Field::Unknown(why) => format!("unknown: {why}"),
        }
    }
}

impl Given {
    pub(crate) fn by_no_session() -> Given {
        Given::unknown(NO_SESSION)
    }

    pub(crate) fn to_a_synthetic_case() -> Given {
        Given::unknown(SYNTHETIC)
    }

    fn unknown(why: &str) -> Given {
        let unknown = || Field::unknown(why);
        Given {
            prompt: unknown(),
            sent_prompt: unknown(),
            ground_rules: unknown(),
            read_first: unknown(),
            may_run: unknown(),
            may_start: unknown(),
            time_limit: unknown(),
            worker: unknown(),
            provider: unknown(),
            wf_build: unknown(),
        }
    }

    pub(crate) fn by(began: Began<'_>) -> anyhow::Result<Given> {
        let journaled = |name| Field::journaled(&began.input, name);
        let prompt = journaled("prompt");
        Ok(Given {
            sent_prompt: sent(began.sent_prompt, &prompt)?,
            prompt,
            ground_rules: Field::unknown(RULES_NOT_JOURNALED),
            read_first: journaled("read_first"),
            may_run: journaled("may_run"),
            may_start: journaled("may_start"),
            time_limit: journaled("time_limit"),
            worker: journaled("worker"),
            provider: journaled("provider"),
            wf_build: match began.build {
                Some(build) => Field::Known(Value::String(build)),
                None => Field::unknown(NO_BUILD),
            },
        })
    }

    pub(crate) fn read(path: &Path) -> anyhow::Result<Given> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        serde_json::from_str(&text)
            .with_context(|| format!("{} does not say what a session was given", path.display()))
    }

    pub(crate) fn write(&self, path: &Path) -> anyhow::Result<()> {
        let text = format!("{}\n", serde_json::to_string_pretty(self)?);
        std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
    }

    pub(crate) fn in_words(&self) -> String {
        [
            ("prompt", &self.prompt),
            ("sent prompt", &self.sent_prompt),
            ("ground rules", &self.ground_rules),
            ("inputs offered first", &self.read_first),
            ("checks offered", &self.may_run),
            ("jobs offered", &self.may_start),
            ("time limit", &self.time_limit),
            ("worker choice", &self.worker),
            ("provider", &self.provider),
            ("wf build", &self.wf_build),
        ]
        .map(|(name, field)| format!("## {name}\n{}\n", field.in_words()))
        .join("\n")
    }
}

fn sent(path: &Path, prompt: &Field) -> anyhow::Result<Field> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Field::unknown(NOT_SAVED)),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", path.display()));
        }
    };
    Ok(match prompt {
        Field::Known(Value::String(journaled)) if text.starts_with(journaled) => {
            Field::Known(Value::String(text))
        }
        _ => Field::unknown(NOT_THIS_PROMPT),
    })
}
