use anyhow::bail;
use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::branch::NUMBER;
use crate::merging::{MergeOutcome, merge};
use crate::verb::{Chosen, Said, Verb};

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

    fn answer(&self, checkout: &Checkout<'_>, chosen: &Chosen) -> anyhow::Result<Said> {
        if std::env::var_os(lane::WF_UNIT).is_some() {
            bail!(
                "this session works a unit, whose pull request wf merges when its checks have passed: submit done and leave the merge to wf"
            );
        }
        let ended = merge(checkout, chosen.merging, self.number)?;
        Ok(Said {
            answer: ended.human().into(),
            json: serde_json::to_value(&ended)?,
            exit: match ended {
                MergeOutcome::Merged { .. } => 0,
                MergeOutcome::Queued { .. } => QUEUED,
            },
        })
    }
}
