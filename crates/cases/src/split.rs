use std::collections::BTreeMap;
use std::path::Path;

use anyhow::ensure;
use clap::{Arg, ArgMatches, ValueEnum, value_parser};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::manifest::Manifest;

const USE: &str = "use";
const ONE_IN: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Split {
    #[value(help = "Open to tuning a harness")]
    Development,
    #[value(help = "Kept for judging finished work")]
    HeldOut,
}

impl Split {
    pub fn name(self) -> &'static str {
        match self {
            Split::Development => "development",
            Split::HeldOut => "held-out",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Use {
    #[value(help = "Tuning a harness: a held-out case is refused")]
    Development,
    #[value(help = "Judging finished work: any case opens")]
    Evaluation,
}

impl Use {
    pub fn name(self) -> &'static str {
        match self {
            Use::Development => "development",
            Use::Evaluation => "evaluation",
        }
    }

    pub(crate) fn may_open(self, split: Split) -> bool {
        match (self, split) {
            (Use::Development, Split::HeldOut) => false,
            (Use::Development, Split::Development) | (Use::Evaluation, _) => true,
        }
    }

    pub(crate) fn arg() -> Arg {
        Arg::new(USE)
            .long(USE)
            .required(true)
            .value_parser(value_parser!(Use))
            .help("What the case is opened for; the log keeps it")
    }

    pub(crate) fn asked(matches: &ArgMatches) -> anyhow::Result<Use> {
        matches.get_one(USE).copied().ok_or_else(|| {
            anyhow::anyhow!("say what the case is for: --use development or --use evaluation")
        })
    }
}

pub fn assigned_split(goal: &str) -> Split {
    let remainder = Sha256::digest(without_case(goal))
        .iter()
        .fold(0, |remainder: u16, byte| {
            (remainder * 256 + u16::from(*byte)) % u16::from(ONE_IN)
        });
    if remainder == 0 {
        Split::HeldOut
    } else {
        Split::Development
    }
}

pub fn refuse_goals_on_both_sides(root: &Path) -> anyhow::Result<()> {
    let cases = Manifest::read_all(root)?;
    refuse_goals_split_among(cases.iter().map(|(id, case)| (id.as_str(), case)))
}

pub(crate) fn refuse_goals_split_among<'a>(
    cases: impl IntoIterator<Item = (&'a str, &'a Manifest)>,
) -> anyhow::Result<()> {
    let mut goals: BTreeMap<String, BTreeMap<Split, Vec<String>>> = BTreeMap::new();
    for (id, manifest) in cases {
        goals
            .entry(without_case(&manifest.goal))
            .or_default()
            .entry(manifest.split)
            .or_default()
            .push(format!("{} ({id})", manifest.title));
    }
    let split_goals: Vec<String> = goals
        .into_iter()
        .filter(|(_, sides)| sides.len() > 1)
        .map(|(goal, sides)| {
            let sides: Vec<String> = sides
                .into_iter()
                .map(|(split, cases)| format!("{}: {}", split.name(), cases.join(", ")))
                .collect();
            format!("the goal {goal} has {}", sides.join("; "))
        })
        .collect();
    ensure!(
        split_goals.is_empty(),
        "cases of one goal share most of their answer, so give them all the same split:\n{}",
        split_goals.join("\n")
    );
    Ok(())
}

fn without_case(goal: &str) -> String {
    goal.to_ascii_lowercase()
}
