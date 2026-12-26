use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::behind::{Behind, compared};
use crate::verb::{Chosen, Said, Verb};
use crate::verbs::open;

const BASE: &str = "The branch a pull request would merge into. Without it, the one the open pull request of this branch merges into, else the one this factory lands on";

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehindBase {
    #[arg(long, value_name = "BRANCH", help = BASE, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    #[serde(default)]
    base: Option<String>,
}

impl Verb for BehindBase {
    const NAME: &'static str = "behind";
    const ABOUT: &'static str = "Say whether the base's new commits change anything for the branch checked out here, before you merge them and run its checks again: must (a conflict, or the base's rules want it up to date), should (they touch files of this change or ones the factory named as touching everything) or need not, with the reason. It fetches the base and merges nothing";

    fn properties() -> Value {
        json!({"base": {"type": "string", "minLength": 1, "description": open::BASE}})
    }

    fn answer(&self, checkout: &Checkout<'_>, chosen: &Chosen) -> anyhow::Result<Said> {
        let behind = behind(checkout, self.base.as_deref(), chosen.touches_everything)?;
        Ok(Said {
            answer: behind.human().into(),
            json: serde_json::to_value(&behind)?,
            exit: 0,
        })
    }
}

pub fn behind(
    checkout: &Checkout<'_>,
    base: Option<&str>,
    touches_everything: &[&str],
) -> anyhow::Result<Behind> {
    compared(checkout, base, touches_everything)
}
