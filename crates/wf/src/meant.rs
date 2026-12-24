use std::ffi::OsString;

use clap::builder::StyledStr;
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{ArgMatches, Command, Error};

use crate::unit_name::{HERE_PREFIX, SPELLINGS, VALUE_NAME};

type Words = &'static [&'static str];

pub const MEANT: [(Words, Words); 3] = [
    (&["show"], &["tracker", "show"]),
    (&["queue"], &["tracker", "list"]),
    (&["tracker", "take"], &["tracker", "claim"]),
];

pub fn matches(
    command: Command,
    built_again: impl FnOnce() -> Command,
    words: impl IntoIterator<Item = OsString>,
) -> Result<ArgMatches, Error> {
    let words: Vec<OsString> = words.into_iter().collect();
    kept_until_exit(command)
        .try_get_matches_from_mut(&words)
        .map_err(|refused| {
            if refused.kind() == ErrorKind::InvalidSubcommand {
                naming_what_is_meant(built_again(), &words, refused)
            } else if lacks_a_unit(&refused) {
                suggesting(refused, format!("name a unit by {SPELLINGS}. A shell drops a bare #N as a comment, so write {HERE_PREFIX}N"))
            } else {
                refused
            }
        })
}

fn kept_until_exit(command: Command) -> &'static mut Command {
    Box::leak(Box::new(command))
}

fn naming_what_is_meant(command: Command, words: &[OsString], mut refused: Error) -> Error {
    let name = command.get_name().to_owned();
    if let Some(said) = no_command(command, words, &refused)
        && let Some((_, meant)) = MEANT.iter().find(|(guess, _)| said == *guess)
    {
        let tip = format!("the command for this is `{name} {}`", meant.join(" "));
        refused.remove(ContextKind::SuggestedSubcommand);
        refused = suggesting(refused, tip);
    }
    refused
}

fn suggesting(mut refused: Error, tip: String) -> Error {
    refused.insert(
        ContextKind::Suggested,
        ContextValue::StyledStrs(vec![StyledStr::from(tip)]),
    );
    refused
}

fn lacks_a_unit(refused: &Error) -> bool {
    let names_a_unit = |argument: &str| {
        argument
            .split_once('<')
            .and_then(|(_, name)| name.split(['>', '|']).next())
            == Some(VALUE_NAME)
    };
    match (refused.kind(), refused.get(ContextKind::InvalidArg)) {
        (ErrorKind::MissingRequiredArgument, Some(ContextValue::Strings(missing))) => {
            missing.iter().any(|argument| names_a_unit(argument))
        }
        (ErrorKind::InvalidValue, Some(ContextValue::String(argument))) => {
            names_a_unit(argument)
                && matches!(refused.get(ContextKind::InvalidValue), Some(ContextValue::String(given)) if given.is_empty())
        }
        _ => false,
    }
}

fn no_command(command: Command, words: &[OsString], refused: &Error) -> Option<Vec<String>> {
    let Some(ContextValue::String(unknown)) = refused.get(ContextKind::InvalidSubcommand) else {
        return None;
    };
    let read = command
        .ignore_errors(true)
        .try_get_matches_from(words)
        .ok()?;
    let mut said = Vec::new();
    let mut at = &read;
    while let Some((name, below)) = at.subcommand() {
        said.push(name.to_owned());
        at = below;
    }
    said.push(unknown.clone());
    Some(said)
}
