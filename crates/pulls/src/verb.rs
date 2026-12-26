use std::process::ExitCode;

use clap::{ArgMatches, Args, Command};
use lane::{KeptTexts, SessionIds, ToolAnswer};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use wf::{Checkout, Factory, Hand, Handler, SessionTool, ToolFn};

use crate::merging::Merging;
use crate::verbs::VERBS;

pub const NAME: &str = "pr";
const VERB: &str = "verb";
const FAILED: u8 = 1;
const ABOUT: &str = "Ask about a pull request of this repository";
const NEVER_IN_A_TRIAL: &str = "this state directory is a trial's, which never reaches GitHub: work from the assignment and the texts github_read gives";

pub struct Said {
    pub human: String,
    pub json: Value,
    pub exit: ExitCode,
}

pub trait Verb: Args + DeserializeOwned {
    const NAME: &'static str;
    const ABOUT: &'static str;

    fn properties() -> Value;

    fn answer(&self, checkout: &Checkout<'_>, merging: &Merging) -> anyhow::Result<Said>;
}

pub struct Entry {
    name: &'static str,
    about: &'static str,
    properties: fn() -> Value,
    declare: fn() -> Command,
    by_hand: fn(&ArgMatches, &Hand<'_, ()>, &Merging) -> anyhow::Result<ExitCode>,
    by_tool: fn(&Checkout<'_>, Value, &Merging) -> anyhow::Result<Said>,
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

fn by_hand<V: Verb>(
    matches: &ArgMatches,
    hand: &Hand<'_, ()>,
    merging: &Merging,
) -> anyhow::Result<ExitCode> {
    let session = SessionIds::of_a_command(|name| std::env::var(name).ok())
        .name_both_its_commands_and_its_tools_give();
    let checkout = Checkout {
        root: hand.root()?,
        gh: hand.gh(),
        state_dir: hand.state_dir(),
        session: session.as_deref(),
    };
    let said = answered(&V::from_arg_matches(matches)?, &checkout, merging)?;
    hand.show(&said.human, &said.json)?;
    Ok(said.exit)
}

fn by_tool<V: Verb>(
    checkout: &Checkout<'_>,
    arguments: Value,
    merging: &Merging,
) -> anyhow::Result<Said> {
    let verb: V = serde_json::from_value(arguments)
        .map_err(|error| anyhow::anyhow!("{NAME} {}: {error}", V::NAME))?;
    answered(&verb, checkout, merging)
}

fn answered<V: Verb>(verb: &V, checkout: &Checkout<'_>, merging: &Merging) -> anyhow::Result<Said> {
    match KeptTexts::in_state_dir(checkout.state_dir) {
        Ok(None) => verb.answer(checkout, merging),
        Ok(Some(_)) => anyhow::bail!(NEVER_IN_A_TRIAL),
        Err(why) => anyhow::bail!(why),
    }
}

pub fn register(factory: Factory) -> Factory {
    register_merging(factory, Merging::ByThePerson)
}

pub fn register_merging(factory: Factory, merging: Merging) -> Factory {
    factory
        .subcommands(
            Command::new(NAME).about(ABOUT),
            FAILED,
            VERBS.iter().map(|verb| {
                let by_hand = move |matches: &ArgMatches, hand: &Hand<'_, ()>| {
                    (verb.by_hand)(matches, hand, &merging)
                };
                ((verb.declare)(), Handler::with_data(by_hand))
            }),
        )
        .tool(tool_merging(merging))
}

pub fn tool() -> SessionTool {
    tool_merging(Merging::ByThePerson)
}

pub fn tool_merging(merging: Merging) -> SessionTool {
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
        call: ToolFn::with_data(move |checkout: &Checkout<'_>, arguments| {
            call(checkout, arguments, &merging).map(ToolAnswer::from)
        }),
    }
}

fn names() -> Vec<&'static str> {
    VERBS.iter().map(|verb| verb.name).collect()
}

fn call(checkout: &Checkout<'_>, arguments: &Value, merging: &Merging) -> Result<String, String> {
    let mut arguments = arguments.clone();
    let asked = arguments
        .as_object_mut()
        .and_then(|given| given.shift_remove(VERB));
    let verb = VERBS
        .iter()
        .find(|verb| asked.as_ref().and_then(Value::as_str) == Some(verb.name))
        .ok_or_else(|| format!("{NAME} takes {VERB}, one of: {}", names().join(", ")))?;
    (verb.by_tool)(checkout, arguments, merging)
        .map(|said| said.human)
        .map_err(|error| format!("{error:#}"))
}
