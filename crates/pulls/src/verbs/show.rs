use std::path::Path;

use clap::Args;
use lane::Gh;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::branch::pull_request_of_the_branch;
use crate::judged::{Shown, judge};
use crate::reading::{Read, read, required_checks};
use crate::verb::{Said, Verb};

const NUMBER: &str =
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

    fn answer(&self, checkout: &Checkout<'_>) -> anyhow::Result<Said> {
        let shown = shown(checkout, self.number)?;
        Ok(Said {
            answer: shown.human().into(),
            json: serde_json::to_value(&shown)?,
            exit: 0,
        })
    }
}

pub fn shown(checkout: &Checkout<'_>, number: Option<u64>) -> anyhow::Result<Shown> {
    let number = match number {
        Some(number) => number,
        None => pull_request_of_the_branch(checkout)?,
    };
    let (_, shown) = read_and_judged(checkout.gh, checkout.root, number)?;
    Ok(shown)
}

pub fn read_and_judged(gh: &Gh, root: &Path, number: u64) -> anyhow::Result<(Read, Shown)> {
    let gh = gh.asking_about(crate::NAME, [number]);
    let read = read(&gh, root, number)?;
    let required = if read.is_open() {
        required_checks(&gh, root, number)
    } else {
        Ok(Vec::new())
    };
    let texts = read.texts();
    let trusted = gh.trusted(root, &texts)?;
    let shown = judge(&read, &required, &trusted);
    Ok((read, shown))
}
