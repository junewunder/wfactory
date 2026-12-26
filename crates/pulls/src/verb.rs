use std::process::ExitCode;

use clap::{ArgMatches, Args, Command};
use lane::KeptTexts;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use wf::Handler::WithoutStore;
use wf::{Checkout, Factory, Hand, InParts, SessionTool, ToolAnswer, ToolFn};

use crate::verbs::VERBS;

pub const NAME: &str = "pr";
const VERB: &str = "verb";
const FAILED: u8 = 1;
const ABOUT: &str = "Ask about a pull request of this repository, or settle the remarks on it";
const NEVER_IN_A_TRIAL: &str = "this state directory is a trial's, which never reaches GitHub: work from the assignment and the texts github_read gives";

pub struct Outside {
    pub source: String,
    pub text: String,
}

pub struct Said {
    pub human: String,
    pub outside: Option<Outside>,
    pub json: Value,
}

pub trait Verb: Args + DeserializeOwned {
    const NAME: &'static str;
    const ABOUT: &'static str;

    fn properties() -> Value;

    fn answer(&self, checkout: &Checkout<'_>) -> anyhow::Result<Said>;
}

pub struct Entry {
    name: &'static str,
    about: &'static str,
    properties: fn() -> Value,
    declare: fn() -> Command,
    by_hand: fn(&ArgMatches, &Hand<'_, ()>) -> anyhow::Result<ExitCode>,
    by_tool: fn(&Checkout<'_>, Value) -> anyhow::Result<Said>,
}

impl Entry {
    pub const fn of<V: Verb>() -> Entry {
        Entry {
            name: V::NAME,
            about: V::ABOUT,
            properties: V::properties,
            declare: declare::<V>,
            by_hand: by_hand::<V>,
            by_tool: by_tool::<V>,
        }
    }
}

fn declare<V: Verb>() -> Command {
    V::augment_args(Command::new(V::NAME).about(V::ABOUT))
}

fn by_hand<V: Verb>(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let checkout = Checkout {
        root: hand.root()?,
        gh: hand.gh(),
        state_dir: hand.state_dir(),
    };
    let said = answered(&V::from_arg_matches(matches)?, &checkout)?;
    let human = match &said.outside {
        Some(outside) => format!("{}\n\n{}", said.human, outside.text),
        None => said.human,
    };
    hand.show(&human, &said.json)?;
    Ok(ExitCode::SUCCESS)
}

fn by_tool<V: Verb>(checkout: &Checkout<'_>, arguments: Value) -> anyhow::Result<Said> {
    let verb: V = serde_json::from_value(arguments)
        .map_err(|error| anyhow::anyhow!("{NAME} {}: {error}", V::NAME))?;
    answered(&verb, checkout)
}

fn answered<V: Verb>(verb: &V, checkout: &Checkout<'_>) -> anyhow::Result<Said> {
    match KeptTexts::in_state_dir(checkout.state_dir) {
        Ok(None) => verb.answer(checkout),
        Ok(Some(_)) => anyhow::bail!(NEVER_IN_A_TRIAL),
        Err(why) => anyhow::bail!(why),
    }
}

pub fn register(factory: Factory) -> Factory {
    factory
        .subcommands(
            Command::new(NAME).about(ABOUT),
            FAILED,
            VERBS
                .iter()
                .map(|verb| ((verb.declare)(), WithoutStore(verb.by_hand))),
        )
        .tool(tool())
}

pub fn tool() -> SessionTool {
    let told: Vec<String> = VERBS
        .iter()
        .map(|verb| format!("{}: {}.", verb.name, verb.about))
        .collect();
    let mut properties = Map::new();
    properties.insert(
        VERB.to_owned(),
        json!({"type": "string", "enum": names(), "description": "What to ask or do"}),
    );
    for verb in VERBS {
        if let Value::Object(own) = (verb.properties)() {
            properties.extend(own);
        }
    }
    SessionTool {
        name: NAME.to_owned(),
        description: format!("{ABOUT}. {}", told.join(" ")),
        input_schema: json!({
            "type": "object",
            "properties": properties,
            "required": [VERB],
            "additionalProperties": false,
        }),
        call: ToolFn::InParts(InParts::Anywhere(call)),
    }
}

fn names() -> Vec<&'static str> {
    VERBS.iter().map(|verb| verb.name).collect()
}

fn call(checkout: &Checkout<'_>, arguments: &Value) -> Result<ToolAnswer, String> {
    let mut arguments = arguments.clone();
    let asked = arguments
        .as_object_mut()
        .and_then(|given| given.shift_remove(VERB));
    let verb = VERBS
        .iter()
        .find(|verb| asked.as_ref().and_then(Value::as_str) == Some(verb.name))
        .ok_or_else(|| format!("{NAME} takes {VERB}, one of: {}", names().join(", ")))?;
    (verb.by_tool)(checkout, arguments)
        .map(|said| {
            let own = ToolAnswer::from(said.human);
            match said.outside {
                Some(Outside { source, text }) => own.outside(source, text),
                None => own,
            }
        })
        .map_err(|error| format!("{error:#}"))
}
