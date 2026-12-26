use clap::{Args, ValueEnum};
use lane::WhoseCommits;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::branch::NUMBER;
use crate::resumed::{Resuming, resumed};
use crate::verb::{Chosen, Said, Verb};
use crate::verbs::{branch_property, start};

pub const NOT_PICKED_UP_EXIT: u8 = 3;
pub const BRANCH: &str =
    "The branch whose open pull request to pick up, in place of a pull request's number";
const FROM: &str = "Which commits to go on with when the local branch has some that the remote's lacks. With remote, the local ones are kept on a branch of their own";
const ANYWAY: &str = "Check the branch out although the pull request is merged, someone else pushed to it within a day, or a unit works on it";

#[derive(Debug, Clone, Copy, ValueEnum, Deserialize)]
#[serde(rename_all = "snake_case")]
enum From {
    Local,
    Remote,
}

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resume {
    #[arg(value_name = "NUMBER", help = NUMBER, conflicts_with = "branch", value_parser = clap::value_parser!(u64).range(1..))]
    #[serde(default)]
    number: Option<u64>,
    #[arg(long, value_name = "BRANCH", help = BRANCH, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    #[serde(default)]
    branch: Option<String>,
    #[arg(long, value_enum, help = FROM)]
    #[serde(default)]
    from: Option<From>,
    #[arg(long, help = start::TREE)]
    #[serde(default)]
    tree: bool,
    #[arg(long, help = ANYWAY)]
    #[serde(default)]
    anyway: bool,
}

impl Verb for Resume {
    const NAME: &'static str = "resume";
    const ABOUT: &'static str = "Pick up an older pull request, your own or a colleague's, before the first edit: first the reasons not to go on, such as a closed issue, another pull request merged for it or commits only this clone has, then its branch checked out here, what keeps it from merging, the remarks still open and what changed on the base in its files. It changes nothing on GitHub";
    const MORE: Option<&'static str> =
        Some("It exits with 3 when it describes the pull request and checks nothing out.");

    fn properties() -> Value {
        json!({
            "number": {"type": "integer", "minimum": 1, "description": NUMBER},
            "branch": branch_property(),
            "from": {"type": "string", "enum": ["local", "remote"], "description": FROM},
            "tree": {"type": "boolean", "description": start::TREE},
            "anyway": {"type": "boolean", "description": ANYWAY},
        })
    }

    fn answer(&self, checkout: &Checkout<'_>, _: &Chosen) -> anyhow::Result<Said> {
        if self.number.is_some() && self.branch.is_some() {
            anyhow::bail!("give either the pull request's number or its branch");
        }
        let resumed = resumed(
            checkout,
            &Resuming {
                number: self.number,
                branch: self.branch.clone(),
                whose_commits: self.from.map(|from| match from {
                    From::Local => WhoseCommits::Local,
                    From::Remote => WhoseCommits::Remote,
                }),
                in_a_new_tree: self.tree,
                anyway: self.anyway,
            },
        )?;
        Ok(Said {
            answer: resumed.answer(),
            json: serde_json::to_value(&resumed)?,
            exit: match resumed.picked_up {
                Some(_) => 0,
                None => NOT_PICKED_UP_EXIT,
            },
        })
    }
}
