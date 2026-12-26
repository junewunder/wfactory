use std::str::FromStr;

use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::{Checkout, SignedDuration, shell_join};

use crate::verb::{Said, Verb};
use crate::waiting::{Ended, Wait, Waited, waited};

pub const TIME_OVER_EXIT: u8 = 7;
const AFTER: &str = "--after";
const NUMBER: &str =
    "The pull request's number. Without it, the open one of the branch checked out here";

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UntilItNeedsYou {
    #[arg(value_name = "NUMBER", help = NUMBER, value_parser = clap::value_parser!(u64).range(1..))]
    number: Option<u64>,
    #[arg(
        long,
        value_name = "LOOK",
        default_value_t = 0,
        value_parser = clap::value_parser!(i64).range(0..),
        help = "Tell only what no look up to this one had seen. The wait before prints the command with it. Without it, all that stands now is new"
    )]
    after: i64,
    #[arg(
        long = "for",
        value_name = "DURATION",
        default_value = "1h",
        value_parser = length,
        help = "The longest to wait, such as 30m or 2h, or 0s to look once"
    )]
    at_most: SignedDuration,
}

fn length(text: &str) -> Result<SignedDuration, String> {
    match SignedDuration::from_str(text) {
        Ok(length) if length >= SignedDuration::ZERO => Ok(length),
        _ => Err(format!(
            "{text:?} is not a time to wait: give a length such as 30m, or 0s to look once"
        )),
    }
}

impl Verb for UntilItNeedsYou {
    const NAME: &'static str = "wait";
    const ABOUT: &'static str = "Wait until a pull request needs its author, and say for what: a check that failed, a conflict, a remark, changes asked for, ready to merge, merged or closed";
    const MORE: Option<&'static str> = Some(
        "Run it in the background: it prints nothing until it ends, and its end wakes the session. It ends at the first of these things and tells all that are new by then, then prints the command that waits for the next one. It also ends when all that is left is the author's own, such as a draft to mark ready.\n\nRemarks by the account signed in here and what the commit before a push had failed wake nobody. While GitHub limits calls, the wait goes on once the limit is over. Waits on one pull request share their looks, one a minute.\n\nExits 0 when something is new, 7 when --for passed first, and says then what is still awaited. Any other code means that the wait itself failed.",
    );
    const ONLY_BY_COMMAND: bool = true;

    fn properties() -> Value {
        json!({})
    }

    fn answer(&self, checkout: &Checkout<'_>) -> anyhow::Result<Said> {
        let mut waited = waited(
            checkout,
            Wait {
                number: self.number,
                after: self.after,
                at_most: self.at_most,
            },
        )?;
        let typed: Vec<String> = std::env::args_os()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        waited.next = next(&typed, self.number.is_some(), &waited);
        Ok(Said {
            answer: waited.human().into(),
            json: serde_json::to_value(&waited)?,
            exit: match waited.ended {
                Ended::Woken => 0,
                Ended::TimeOver => TIME_OVER_EXIT,
            },
        })
    }
}

fn next(typed: &[String], names_the_number: bool, waited: &Waited) -> Option<String> {
    if waited.is_merged() {
        return None;
    }
    let mut words = Vec::new();
    let mut typed = typed.iter();
    while let Some(word) = typed.next() {
        if word == AFTER {
            typed.next();
        } else if !word.starts_with("--after=") {
            words.push(word.clone());
        }
    }
    if !names_the_number {
        words.extend(waited.number.map(|number| number.to_string()));
    }
    words.extend([AFTER.to_owned(), waited.after.to_string()]);
    Some(shell_join(&words))
}

#[cfg(test)]
mod tests {
    use super::next;
    use crate::waiting::{Ended, Waited};

    #[test]
    fn the_next_command_is_the_one_typed_with_the_number_and_the_new_look() {
        let waited = Waited {
            ended: Ended::Woken,
            number: Some(7),
            url: None,
            title: None,
            things: Vec::new(),
            told_before: Vec::new(),
            awaited: Vec::new(),
            not_known: Vec::new(),
            left_out: Vec::new(),
            after: 90,
            next: None,
        };
        for (typed, names_the_number, then) in [
            ("./f pr wait", false, "./f pr wait 7 --after 90"),
            (
                "f --state-dir s pr wait 7 --after 12 --for 2h",
                true,
                "f --state-dir s pr wait 7 --for 2h --after 90",
            ),
            ("f pr wait --after=12 7", true, "f pr wait 7 --after 90"),
        ] {
            let typed: Vec<String> = typed.split(' ').map(str::to_owned).collect();
            assert_eq!(next(&typed, names_the_number, &waited).unwrap(), then);
        }
    }
}
