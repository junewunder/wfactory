use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::branch::NUMBER;
use crate::failed::failed;
use crate::verb::{Chosen, Said, Verb};
use crate::verbs::number_property;

const NOT_STARTED: u8 = 1;
const RERUN: &str = "Also start the failed jobs of GitHub Actions once more. One commit gets one rerun, whoever asks for it";

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Failed {
    #[arg(value_name = "NUMBER", help = NUMBER, value_parser = clap::value_parser!(u64).range(1..))]
    #[serde(default)]
    number: Option<u64>,
    #[arg(long, help = RERUN)]
    #[serde(default)]
    rerun: bool,
}

impl Verb for Failed {
    const NAME: &'static str = "failed";
    const ABOUT: &'static str = "Say for each failed check of a pull request whether it also fails without the change, passed and failed on the same commit, or was seen only here, with links to the runs on the base, on other open pull requests and on this commit. It can start the failed jobs once more";
    const MORE: Option<&'static str> = Some(
        "A failure counts as the same one only when every test that failed here failed there too, and every test that never finished here never finished there. For a merged pull request, the base is the one from before the merge. The answer decides nothing about merging.\n\nExits 0, or 1 when --rerun was given and started nothing.",
    );

    fn properties() -> Value {
        json!({
            "number": number_property(),
            "rerun": {"type": "boolean", "description": RERUN},
        })
    }

    fn answer(&self, checkout: &Checkout<'_>, _: &Chosen) -> anyhow::Result<Said> {
        let found = failed(checkout, self.number, self.rerun)?;
        Ok(Said {
            answer: found.human().into(),
            json: serde_json::to_value(&found)?,
            exit: match self.rerun && !found.was_started_again() {
                true => NOT_STARTED,
                false => 0,
            },
        })
    }
}
