use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::change::{Change, ChangeCheck, look_over};
use crate::verb::{BASE, Chosen, Said, Verb};

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfBranch {
    #[arg(long, value_name = "BRANCH", help = BASE, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    #[serde(default)]
    base: Option<String>,
}

impl Verb for OfBranch {
    const NAME: &'static str = "change";
    const ABOUT: &'static str = "Look over everything the branch checked out here would add to the remote's base, committed work only, and name what does not belong: commits of another branch or already on the base, conflict markers, large, binary or ignored files, links out of the repository, and files that differ only in white space or mode. It fetches the base and removes nothing";

    fn properties() -> Value {
        json!({"base": {"type": "string", "minLength": 1, "description": BASE}})
    }

    fn answer(&self, checkout: &Checkout<'_>, chosen: &Chosen) -> anyhow::Result<Said> {
        let change = change(checkout, self.base.as_deref(), chosen.own_checks)?;
        Ok(Said {
            answer: change.human().into(),
            json: serde_json::to_value(&change)?,
            exit: 0,
        })
    }
}

pub fn change(
    checkout: &Checkout<'_>,
    base: Option<&str>,
    own_checks: &[ChangeCheck],
) -> anyhow::Result<Change> {
    look_over(checkout, base, own_checks)
}
