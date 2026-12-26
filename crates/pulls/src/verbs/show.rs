use std::path::Path;

use clap::Args;
use lane::Gh;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::branch::{NUMBER, pull_request_meant};
use crate::judged::{Shown, judge};
use crate::last_shown::LastShown;
use crate::merging::Merging;
use crate::reading::{Read, read, required_checks};
use crate::verb::{Said, Verb};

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
        let last_shown = LastShown::to_this_session(checkout, shown.number);
        if let Err(error) = last_shown.keep(&shown) {
            shown.not_known.push(format!(
                "whether a later merge sees commits pushed from now on, since this look could not be kept: {error:#}"
            ));
        }
        Ok(Said {
            answer: shown.human().into(),
            json: serde_json::to_value(&shown)?,
            exit: 0,
        })
    }
}

pub fn shown(checkout: &Checkout<'_>, number: Option<u64>) -> anyhow::Result<Shown> {
    let number = pull_request_meant(checkout, number)?;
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
