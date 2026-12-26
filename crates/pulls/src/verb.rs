use std::process::ExitCode;

use clap::{ArgMatches, Args, Command};
use lane::KeptTexts;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use wf::Handler::WithoutStore;
use wf::{Checkout, Factory, Hand, SessionTool, ToolFn};

use crate::change::{ChangeCheck, NoneOfItsOwn, OwnChecks};
use crate::verbs::verbs;

pub const NAME: &str = "pr";
pub const BASE: &str = "The branch a pull request would merge into. Without it, the default branch";
const VERB: &str = "verb";
const FAILED: u8 = 1;
const ABOUT: &str = "Ask about a pull request of this repository";
const NEVER_IN_A_TRIAL: &str = "this state directory is a trial's, which never reaches GitHub: work from the assignment and the texts github_read gives";

pub struct Said {
    pub human: String,
    pub json: Value,
}

pub struct Asked<'a> {
    pub checkout: &'a Checkout<'a>,
    pub own_checks: &'static [ChangeCheck],
}

pub trait Verb: Args + DeserializeOwned {
    const NAME: &'static str;
    const ABOUT: &'static str;

    fn properties() -> Value;

    fn answer(&self, asked: &Asked<'_>) -> anyhow::Result<Said>;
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
    pub const fn of<V: Verb, C: OwnChecks>() -> Entry {
        Entry {
            name: V::NAME,
            about: V::ABOUT,
            properties: V::properties,
            declare: declare::<V>,
            by_hand: by_hand::<V, C>,
            by_tool: by_tool::<V, C>,
        }
    }
}

fn declare<V: Verb>() -> Command {
    V::augment_args(Command::new(V::NAME).about(V::ABOUT))
}

fn by_hand<V: Verb, C: OwnChecks>(
    matches: &ArgMatches,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<ExitCode> {
    let checkout = Checkout {
        root: hand.root()?,
        gh: hand.gh(),
        state_dir: hand.state_dir(),
    };
    let said = answered::<V, C>(&V::from_arg_matches(matches)?, &checkout)?;
    hand.show(&said.human, &said.json)?;
    Ok(ExitCode::SUCCESS)
}

fn by_tool<V: Verb, C: OwnChecks>(
    checkout: &Checkout<'_>,
    arguments: Value,
) -> anyhow::Result<Said> {
    let verb: V = serde_json::from_value(arguments)
        .map_err(|error| anyhow::anyhow!("{NAME} {}: {error}", V::NAME))?;
    answered::<V, C>(&verb, checkout)
}

fn answered<V: Verb, C: OwnChecks>(verb: &V, checkout: &Checkout<'_>) -> anyhow::Result<Said> {
    match KeptTexts::in_state_dir(checkout.state_dir) {
        Ok(None) => verb.answer(&Asked {
            checkout,
            own_checks: C::CHECKS,
        }),
        Ok(Some(_)) => anyhow::bail!(NEVER_IN_A_TRIAL),
        Err(why) => anyhow::bail!(why),
    }
}

pub fn register(factory: Factory) -> Factory {
    register_with::<NoneOfItsOwn>(factory)
}

pub fn register_with<C: OwnChecks>(factory: Factory) -> Factory {
    factory
        .subcommands(
            Command::new(NAME).about(ABOUT),
            FAILED,
            verbs::<C>()
                .into_iter()
                .map(|verb| ((verb.declare)(), WithoutStore(verb.by_hand))),
        )
        .tool(tool_with::<C>())
}

pub fn tool() -> SessionTool {
    tool_with::<NoneOfItsOwn>()
}

pub fn tool_with<C: OwnChecks>() -> SessionTool {
    let verbs = verbs::<C>();
    let told: Vec<String> = verbs
        .iter()
        .map(|verb| format!("{}: {}.", verb.name, verb.about))
        .collect();
    let mut properties = Map::new();
    properties.insert(
        VERB.to_owned(),
        json!({"type": "string", "enum": names(&verbs), "description": "What to ask"}),
    );
    for verb in &verbs {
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
        call: ToolFn::Anywhere(call::<C>),
    }
}

fn names(verbs: &[Entry]) -> Vec<&'static str> {
    verbs.iter().map(|verb| verb.name).collect()
}

fn call<C: OwnChecks>(checkout: &Checkout<'_>, arguments: &Value) -> Result<String, String> {
    let mut arguments = arguments.clone();
    let asked = arguments
        .as_object_mut()
        .and_then(|given| given.shift_remove(VERB));
    let verbs = verbs::<C>();
    let verb = verbs
        .iter()
        .find(|verb| asked.as_ref().and_then(Value::as_str) == Some(verb.name))
        .ok_or_else(|| format!("{NAME} takes {VERB}, one of: {}", names(&verbs).join(", ")))?;
    (verb.by_tool)(checkout, arguments)
        .map(|said| said.human)
        .map_err(|error| format!("{error:#}"))
}
