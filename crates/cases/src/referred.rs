use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use lane::{Gh, IssueRef, KeptText, KeptTexts, PullRequestAsOf, Repository, Stood, TextAsOf};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::trial::ASSIGNMENT;

const LISTS: [&str; 3] = ["subIssues", "blockedBy", "blocking"];
const MAY_HAVE_SOLVED_IT: &str = "it is a pull request that solved the case, or may have";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Referred {
    as_of: Timestamp,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    kept: Vec<KeptText>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    left_out: Vec<LeftOut>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LeftOut {
    pub number: u64,
    pub why: String,
}

pub(crate) struct Taken<'a> {
    pub(crate) issue: &'a IssueRef,
    pub(crate) gathered: &'a str,
    pub(crate) took: Timestamp,
    pub(crate) landed: Option<&'a str>,
    pub(crate) own_branch: &'a str,
    pub(crate) own_pull_requests: &'a [u64],
}

impl Referred {
    pub(crate) fn at_the_take(
        root: &Path,
        gh: &Gh,
        taken: &Taken<'_>,
    ) -> anyhow::Result<Option<Referred>> {
        let numbers = numbers_in(taken.gathered, taken.issue)?;
        if numbers.is_empty() {
            return Ok(None);
        }
        let mut referred = Referred {
            as_of: taken.took,
            kept: Vec::new(),
            left_out: Vec::new(),
        };
        for number in numbers {
            match taken.text_of(root, gh, number)? {
                Ok(kept) => referred.kept.push(kept),
                Err(why) => referred.left_out.push(LeftOut { number, why }),
            }
        }
        Ok(Some(referred))
    }

    pub(crate) fn keeps_any(&self) -> bool {
        !self.kept.is_empty()
    }

    pub(crate) fn texts(&self) -> KeptTexts {
        KeptTexts {
            as_of: self.as_of,
            texts: self.kept.clone(),
        }
    }

    pub(crate) fn numbers(self) -> (Vec<u64>, Vec<LeftOut>) {
        let kept = self.kept.iter().map(|kept| kept.number).collect();
        (kept, self.left_out)
    }
}

impl Taken<'_> {
    fn text_of(
        &self,
        root: &Path,
        gh: &Gh,
        number: u64,
    ) -> anyhow::Result<Result<KeptText, String>> {
        if self.own_pull_requests.contains(&number) {
            return Ok(Err(MAY_HAVE_SOLVED_IT.to_owned()));
        }
        let issue = IssueRef {
            repo: self.issue.repo.clone(),
            number,
        };
        let read = gh
            .text_as_of(root, &issue, self.took)
            .with_context(|| format!("cannot read {}, which its issue refers to", issue.key()))?;
        Ok(match read {
            TextAsOf::CannotBeKnown { why } => Err(why),
            TextAsOf::Stood(Stood {
                pull_request: Some(pull_request),
                ..
            }) if self.may_be_solved_by(&pull_request) => Err(MAY_HAVE_SOLVED_IT.to_owned()),
            TextAsOf::Stood(Stood {
                title,
                body,
                pull_request,
            }) => Ok(KeptText {
                number,
                pull_request: pull_request.is_some(),
                title,
                body,
            }),
        })
    }

    fn may_be_solved_by(&self, pull_request: &PullRequestAsOf) -> bool {
        let PullRequestAsOf {
            was_open,
            branch,
            merged_as,
            closes,
        } = pull_request;
        branch == self.own_branch
            || (merged_as.is_some() && merged_as.as_deref() == self.landed)
            || (*was_open && closes.contains(&self.issue.number))
    }
}

fn numbers_in(gathered: &str, at: &IssueRef) -> anyhow::Result<BTreeSet<u64>> {
    let issue: Value = serde_json::from_str(gathered)
        .with_context(|| format!("the gathered {ASSIGNMENT} does not describe an issue"))?;
    let url = issue["url"].as_str().map_or_else(
        || format!("https://github.com/{}/issues/{}", at.repo, at.number),
        str::to_owned,
    );
    let url = url.to_ascii_lowercase();
    let repository = Repository::of_issue(&url).with_context(|| {
        format!("the gathered {ASSIGNMENT} has the url {url:?}, which names no issue")
    })?;
    let (here, _) = lane::without_scheme(&url)
        .rsplit_once('/')
        .unwrap_or_default();
    let comments = issue["comments"].as_array().into_iter().flatten();
    let linked = LISTS
        .iter()
        .filter_map(|list| issue[list]["nodes"].as_array())
        .flatten()
        .chain([&issue["parent"]]);
    let texts = [&issue["title"], &issue["body"]]
        .into_iter()
        .chain(comments.map(|comment| &comment["body"]))
        .chain(linked.map(|linked| &linked["url"]))
        .filter_map(Value::as_str);
    Ok(texts
        .flat_map(|text| repository.references(&text.to_ascii_lowercase()))
        .filter_map(|reference| {
            let issue = reference.issue?;
            issue.strip_prefix(here)?.strip_prefix('/')?.parse().ok()
        })
        .filter(|number| *number != 0 && *number != at.number)
        .collect())
}
