use std::process::ExitCode;

use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::branch::pull_request_of_the_branch;
use crate::judged::{Shown, judge};
use crate::last_shown::LastShown;
use crate::merging::Merging;
use crate::reading::{Read, read, required_checks};
use crate::verb::{Said, Verb};

pub const NUMBER: &str =
    "The pull request's number. Without it, the open one of the branch checked out here";

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Show {
    #[arg(value_name = "NUMBER", help = NUMBER, value_parser = clap::value_parser!(u64).range(1..))]
    #[serde(default)]
    number: Option<u64>,
}

impl Verb for Show {
    const NAME: &'static str = "show";
    const ABOUT: &'static str = "List everything that keeps a pull request from merging, and whose turn each thing is: the author, a named reviewer or a check";

    fn properties() -> Value {
        json!({"number": {"type": "integer", "minimum": 1, "description": NUMBER}})
    }

    fn answer(&self, checkout: &Checkout<'_>, _: &Merging) -> anyhow::Result<Said> {
        let mut shown = shown(checkout, self.number)?;
        let last_shown = LastShown::to_this_session(checkout.state_dir, shown.number);
        if let Err(error) = last_shown.keep(&shown) {
            shown.not_known.push(format!(
                "whether a later merge sees commits pushed from now on, since this look could not be kept: {error:#}"
            ));
        }
        Ok(Said {
            human: shown.human(),
            json: serde_json::to_value(&shown)?,
            exit: ExitCode::SUCCESS,
        })
    }
}

pub fn shown(checkout: &Checkout<'_>, number: Option<u64>) -> anyhow::Result<Shown> {
    let number = match number {
        Some(number) => number,
        None => pull_request_of_the_branch(checkout)?,
    };
    Ok(look(checkout, number)?.shown)
}

pub struct Look {
    pub read: Read,
    pub shown: Shown,
}

pub fn look(checkout: &Checkout<'_>, number: u64) -> anyhow::Result<Look> {
    let gh = checkout.gh.asking_about(crate::NAME, [number]);
    let read = read(&gh, checkout.root, number)?;
    let required = if read.is_open() {
        required_checks(&gh, checkout.root, number)
    } else {
        Ok(Vec::new())
    };
    let texts = read.texts();
    let trusted = gh.trusted(checkout.root, &texts)?;
    let shown = judge(&read, &required, &trusted);
    Ok(Look { read, shown })
}
