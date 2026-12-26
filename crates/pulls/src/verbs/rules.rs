use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::host::host_of;
use crate::rules::{Rules, read};
use crate::verb::{BASE, Chosen, Said, Verb};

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

    fn answer(&self, checkout: &Checkout<'_>, _: &Chosen) -> anyhow::Result<Said> {
        host_of(checkout)?.rules(self.base.as_deref())
    }
}

pub fn rules(checkout: &Checkout<'_>, base: Option<&str>) -> anyhow::Result<Rules> {
    read(checkout.gh, checkout.root, base)
}
