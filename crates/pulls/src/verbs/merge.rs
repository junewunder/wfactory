use std::process::ExitCode;

use anyhow::bail;
use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::merging::{Ended, Merging, merge};
use crate::verb::{Said, Verb};
use crate::verbs::show::NUMBER;

const QUEUED: u8 = 3;

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Merge {
    #[arg(value_name = "NUMBER", help = NUMBER, value_parser = clap::value_parser!(u64).range(1..))]
    #[serde(default)]
    number: Option<u64>,
}

impl Verb for Merge {
    const NAME: &'static str = "merge";
    const ABOUT: &'static str = "Merge a pull request by the repository's rules, where the factory allows it (pulls::register_merging), and say \"merged\" only with the commit that is on the base. The command exits 0 once it is merged and 3 while it is queued";

    fn properties() -> Value {
        json!({"number": {"type": "integer", "minimum": 1, "description": NUMBER}})
    }

    fn answer(&self, checkout: &Checkout<'_>, merging: &Merging) -> anyhow::Result<Said> {
        if std::env::var_os(lane::WF_UNIT).is_some() {
            bail!(
                "this session works a unit, whose pull request wf merges when its checks have passed: submit done and leave the merge to wf"
            );
        }
        let ended = merge(checkout, *merging, self.number)?;
        Ok(Said {
            human: ended.human(),
            json: serde_json::to_value(&ended)?,
            exit: match ended {
                Ended::Merged { .. } => ExitCode::SUCCESS,
                Ended::Queued { .. } => ExitCode::from(QUEUED),
            },
        })
    }
}
