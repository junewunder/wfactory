use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use wf::Checkout;

use crate::issue::link::Asked;
use crate::issue::read;
use crate::issue::shown::IssueShown;
use crate::verb::{Chosen, Said, Verb};
use crate::verbs::issue_property;

const ISSUE: &str = "The issue's number, or a link to it";
const BEFORE: &str = "Give only the comments before the one with this number, as an earlier answer that left some out says";

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehindIssue {
    #[arg(value_name = "ISSUE", help = ISSUE)]
    issue: Asked,
    #[arg(long, value_name = "N", help = BEFORE)]
    #[serde(default)]
    before: Option<usize>,
}

impl Verb for BehindIssue {
    const NAME: &'static str = "issue";
    const ABOUT: &'static str = "Give everything behind an issue in one answer: whether it is closed, blocked or in someone's hands, its text and discussion, its parent, blockers and sub-issues, each pull request linked to it, and what was tried for it before without landing";

    fn properties() -> Value {
        json!({
            "issue": issue_property(),
            "before": {"type": "integer", "minimum": 1, "description": BEFORE},
        })
    }

    fn answer(&self, checkout: &Checkout<'_>, _: &Chosen) -> anyhow::Result<Said> {
        let shown = issue(checkout, &self.issue, self.before)?;
        Ok(Said {
            answer: shown.answer(),
            json: serde_json::to_value(&shown)?,
            exit: 0,
        })
    }
}

pub fn issue(
    checkout: &Checkout<'_>,
    asked: &Asked,
    before: Option<usize>,
) -> anyhow::Result<IssueShown> {
    read(checkout, asked, before)
}
