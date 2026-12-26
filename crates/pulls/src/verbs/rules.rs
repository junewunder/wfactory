use std::process::ExitCode;

use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::merging::Merging;
use crate::rules::{Rules, read};
use crate::verb::{Said, Verb};

const BASE: &str = "The branch a pull request would merge into. Without it, the default branch";

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfRepository {
    #[arg(long, value_name = "BRANCH", help = BASE, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    #[serde(default)]
    base: Option<String>,
}

impl Verb for OfRepository {
    const NAME: &'static str = "rules";
    const ABOUT: &'static str = "Say what this repository asks of a pull request, each line with its source: description templates, contributing guide, form of titles, merge methods, required checks and reviews, sign-off and release notes";

    fn properties() -> Value {
        json!({"base": {"type": "string", "minLength": 1, "description": BASE}})
    }

    fn answer(&self, checkout: &Checkout<'_>, _: &Merging) -> anyhow::Result<Said> {
        let rules = rules(checkout, self.base.as_deref())?;
        Ok(Said {
            human: rules.human(),
            json: serde_json::to_value(&rules)?,
            exit: ExitCode::SUCCESS,
        })
    }
}

pub fn rules(checkout: &Checkout<'_>, base: Option<&str>) -> anyhow::Result<Rules> {
    read(checkout.gh, checkout.root, base)
}
