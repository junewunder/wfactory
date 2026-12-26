use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::halfway::{LeftHalfway, left_by};
use crate::verb::{Chosen, Said, Verb};

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Halfway {}

impl Verb for Halfway {
    const NAME: &'static str = "left";
    const ABOUT: &'static str = "List what stopped halfway in this repository, each with its age and the command for its next step: work that is only on this machine, your open pull requests by whose turn it is, and finished branches and work trees that can go";
    const MORE: Option<&'static str> = Some(
        "It only looks: it deletes, closes, pushes and fetches nothing. What is on a remote or merged is judged by what this clone last fetched and by what GitHub says of each branch's pull requests. A draft with no commit for two weeks is called stopped. Without network it lists what git knows here and says what it did not read.",
    );

    fn properties() -> Value {
        json!({})
    }

    fn answer(&self, checkout: &Checkout<'_>, _: &Chosen) -> anyhow::Result<Said> {
        let left = left(checkout)?;
        Ok(Said {
            answer: left.human().into(),
            json: serde_json::to_value(&left)?,
            exit: 0,
        })
    }
}

pub fn left(checkout: &Checkout<'_>) -> anyhow::Result<LeftHalfway> {
    let program = std::env::args_os().next().unwrap_or_default();
    left_by(checkout, &program.to_string_lossy())
}
