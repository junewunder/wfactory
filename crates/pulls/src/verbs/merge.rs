use anyhow::bail;
use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::branch::NUMBER;
use crate::host::host_of;
use crate::verb::{Chosen, Said, Verb};
use crate::verbs::number_property;

pub const NOT_YET: u8 = 3;

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Merge {
    #[arg(value_name = "NUMBER", help = NUMBER, value_parser = clap::value_parser!(u64).range(1..))]
    #[serde(default)]
    number: Option<u64>,
}

impl Verb for Merge {
    const NAME: &'static str = "merge";
    const ABOUT: &'static str = "Merge a pull request by the repository's rules, where the factory allows it (pulls::register_merging), and say \"merged\" only with the commit that is on the base. The command exits 0 once it is merged and 3 while it is queued or its checks still run";

    fn properties() -> Value {
        json!({"number": number_property()})
    }

    fn answer(&self, checkout: &Checkout<'_>, chosen: &Chosen) -> anyhow::Result<Said> {
        if std::env::var_os(lane::WF_UNIT).is_some()
            || checkout.holds_unit().map_err(anyhow::Error::msg)?
        {
            bail!(
                "this session works a unit, whose pull request wf merges when its checks have passed: submit done and leave the merge to wf"
            );
        }
        host_of(checkout)?.merges(chosen.merging, self.number)
    }
}
