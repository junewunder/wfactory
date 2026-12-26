use std::collections::BTreeSet;

use anyhow::{Context, bail};
use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use store::Store;
use wf::Checkout;

use crate::branch::merged_one_meant;
use crate::done::here::Here;
use crate::done::{Done, Every, Finishing, asked, found};
use crate::left::LeftNotes;
use crate::verb::{Chosen, Said, Verb};
use crate::verbs::number_property;

pub const NUMBER: &str =
    "The pull request's number. Without it, the merged one of the branch checked out here";
const EVERY: &str =
    "Look at every merged pull request that has a branch here, and only list what would be done";
const YES: &str = "Do what every lists. Each thing is looked at again first";

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finish {
    #[arg(value_name = "NUMBER", help = NUMBER, value_parser = clap::value_parser!(u64).range(1..))]
    #[serde(default)]
    number: Option<u64>,
    #[arg(long, help = EVERY, conflicts_with = "number")]
    #[serde(default)]
    every: bool,
    #[arg(long, help = YES, requires = "every")]
    #[serde(default)]
    yes: bool,
}

impl Verb for Finish {
    const NAME: &'static str = "done";
    const ABOUT: &'static str = "Finish after a merge: close the issue the pull request names with a word such as closes, file or show as the factory chose what it left for later, remove its work tree and its local and remote branch, and bring the local base up to date. What holds work that was not in the pull request is kept and named";

    fn properties() -> Value {
        json!({
            "number": number_property(),
            "every": {"type": "boolean", "description": EVERY},
            "yes": {"type": "boolean", "description": YES},
        })
    }

    fn answer(&self, checkout: &Checkout<'_>, chosen: &Chosen) -> anyhow::Result<Said> {
        let (human, json, failed) = match (self.every, self.number) {
            (true, Some(_)) => bail!("give either number or every, not both"),
            (false, _) if self.yes => {
                bail!("yes goes with every: without every, one pull request is finished right away")
            }
            (true, None) => {
                let every = every_merged(checkout, chosen.left_notes, self.yes)?;
                (every.human(), serde_json::to_value(&every)?, every.failed())
            }
            (false, number) => {
                let done = done(checkout, chosen.left_notes, number)?;
                (done.human(), serde_json::to_value(&done)?, done.failed())
            }
        };
        if failed {
            bail!("not all of it could be done:\n{human}");
        }
        Ok(Said {
            answer: human.into(),
            json,
            exit: 0,
        })
    }
}

fn store_of(checkout: &Checkout<'_>) -> anyhow::Result<Option<Store>> {
    let database = checkout.state_dir.join(wf::DATABASE_FILE);
    if !database.exists() {
        return Ok(None);
    }
    Store::open_to_read(&database)
        .map(Some)
        .with_context(|| format!("cannot read the state at {}", database.display()))
}

pub fn done(
    checkout: &Checkout<'_>,
    left_notes: LeftNotes,
    number: Option<u64>,
) -> anyhow::Result<Done> {
    let number = merged_one_meant(checkout, number)?;
    let gh = checkout.gh.asking_about(crate::NAME, [number]);
    let merged = asked::pull_request(&gh, checkout.root, number)?;
    if merged.state != "MERGED" {
        bail!(
            "#{number} is {}, not merged, so nothing was touched",
            merged.state.to_lowercase()
        );
    }
    let store = store_of(checkout)?;
    let mut here = Here::of(checkout, store.as_ref());
    let mut finishing = Finishing::new(&gh, &mut here, &merged, left_notes, true);
    finishing.all_but_the_base();
    finishing.base();
    Ok(finishing.done())
}

pub fn every_merged(
    checkout: &Checkout<'_>,
    left_notes: LeftNotes,
    yes: bool,
) -> anyhow::Result<Every> {
    let store = store_of(checkout)?;
    let mut here = Here::of(checkout, store.as_ref());
    let found = found::merged_with_a_branch_here(checkout.gh, &here)?;
    let mut every = Every {
        doing: yes,
        ..Every::default()
    };
    let mut bases = BTreeSet::new();
    for number in found {
        let gh = checkout.gh.asking_about(crate::NAME, [number]);
        let merged = match asked::pull_request(&gh, checkout.root, number) {
            Ok(merged) => merged,
            Err(error) => {
                every.not_read.push(format!("#{number}: {error:#}"));
                continue;
            }
        };
        if merged.state != "MERGED" {
            continue;
        }
        let mut finishing = Finishing::new(&gh, &mut here, &merged, left_notes, yes);
        finishing.all_but_the_base();
        if bases.insert(merged.base_ref_name.clone()) {
            finishing.base();
        }
        every.pull_requests.push(finishing.done());
    }
    Ok(every)
}
