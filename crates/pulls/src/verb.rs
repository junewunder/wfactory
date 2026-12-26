use std::process::ExitCode;

use clap::{ArgMatches, Args, Command};
use lane::KeptTexts;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use wf::Handler::WithoutStore;
use wf::{Checkout, Factory, Hand, SessionTool, ToolFn};

use crate::verbs::VERBS;

pub const NAME: &str = "pr";
const VERB: &str = "verb";
const FAILED: u8 = 1;
const ABOUT: &str = "Ask about a pull request of this repository";
const NEVER_IN_A_TRIAL: &str = "this state directory is a trial's, which never reaches GitHub: work from the assignment and the texts github_read gives";

pub struct Said {
    pub human: String,
    pub json: Value,
    pub exit: u8,
}

pub trait Verb: Args + DeserializeOwned {
    const NAME: &'static str;
    const ABOUT: &'static str;
    const MORE: Option<&'static str> = None;
    const ONLY_BY_COMMAND: bool = false;

    fn properties() -> Value;

    fn answer(&self, checkout: &Checkout<'_>) -> anyhow::Result<Said>;
}

pub struct Entry {
    name: &'static str,
    about: &'static str,
    only_by_command: bool,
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
            only_by_command: V::ONLY_BY_COMMAND,
            properties: V::properties,
            declare: declare::<V>,
            by_hand: by_hand::<V>,
            by_tool: by_tool::<V>,
        }
    }
}

fn declare<V: Verb>() -> Command {
    V::augment_args(Command::new(V::NAME).about(V::ABOUT).after_help(V::MORE))
}

fn by_hand<V: Verb>(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let checkout = Checkout {
        root: hand.root()?,
        gh: hand.gh(),
        state_dir: hand.state_dir(),
    };
    let said = answered(&V::from_arg_matches(matches)?, &checkout)?;
    hand.show(&said.human, &said.json)?;
    Ok(ExitCode::from(said.exit))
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
        .map(|verb| match verb.only_by_command {
            false => format!("{}: {}.", verb.name, verb.about),
            true => format!(
                "In the shell only, as the factory's command {NAME} {}: {}.",
                verb.name, verb.about
            ),
        })
        .collect();
    let mut properties = Map::new();
    properties.insert(
        VERB.to_owned(),
        json!({"type": "string", "enum": names(), "description": "What to ask"}),
    );
    for verb in by_tool_too() {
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
        call: ToolFn::Anywhere(call),
    }
}

fn by_tool_too() -> impl Iterator<Item = &'static Entry> {
    VERBS.iter().filter(|verb| !verb.only_by_command)
}

fn names() -> Vec<&'static str> {
    by_tool_too().map(|verb| verb.name).collect()
}

fn call(checkout: &Checkout<'_>, arguments: &Value) -> Result<String, String> {
    let mut arguments = arguments.clone();
    let asked = arguments
        .as_object_mut()
        .and_then(|given| given.shift_remove(VERB));
    let verb = by_tool_too()
        .find(|verb| asked.as_ref().and_then(Value::as_str) == Some(verb.name))
        .ok_or_else(|| format!("{NAME} takes {VERB}, one of: {}", names().join(", ")))?;
    (verb.by_tool)(checkout, arguments)
        .map(|said| said.human)
        .map_err(|error| format!("{error:#}"))
}
