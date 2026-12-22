use std::fmt::{Display, Formatter};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

const GITHUB: &str = "https://github.com/";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Goal {
    repo: Option<String>,
    number: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "{0:?} is no issue reference: write the goal's issue as #12, owner/repo#12 or https://github.com/owner/repo/issues/12"
)]
pub struct BadGoal(String);

fn is_repo(text: &str) -> bool {
    let is_name = |name: &str| {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    text.split_once('/')
        .is_some_and(|(owner, name)| is_name(owner) && is_name(name))
}

fn parse(text: &str) -> Option<Goal> {
    let (repo, number) = match text.strip_prefix(GITHUB) {
        Some(path) => path.split_once("/issues/")?,
        None => text.split_once('#')?,
    };
    let from_url = text.starts_with(GITHUB);
    if !(is_repo(repo) || repo.is_empty() && !from_url) {
        return None;
    }
    if !number.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(Goal {
        repo: (!repo.is_empty()).then(|| repo.to_owned()),
        number: number.parse().ok().filter(|number| *number > 0)?,
    })
}

impl Display for Goal {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}#{}",
            self.repo.as_deref().unwrap_or_default(),
            self.number
        )
    }
}

impl FromStr for Goal {
    type Err = BadGoal;

    fn from_str(text: &str) -> Result<Goal, BadGoal> {
        parse(text).ok_or_else(|| BadGoal(text.to_owned()))
    }
}

impl TryFrom<String> for Goal {
    type Error = BadGoal;

    fn try_from(text: String) -> Result<Goal, BadGoal> {
        text.parse()
    }
}

impl From<Goal> for String {
    fn from(goal: Goal) -> String {
        goal.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::Goal;

    #[test]
    fn a_goal_is_an_issue_of_this_repo_or_of_a_named_one() {
        for (written, kept) in [
            ("#12", "#12"),
            ("made/up#12", "made/up#12"),
            ("https://github.com/made/up/issues/12", "made/up#12"),
        ] {
            assert_eq!(written.parse::<Goal>().unwrap().to_string(), kept);
        }
        for other in [
            "",
            "12",
            "#",
            "#0",
            "#+1",
            "made#12",
            "ship faster",
            "https://github.com//issues/12",
            "https://github.com/made/up/pull/12",
        ] {
            let refused = other.parse::<Goal>().unwrap_err().to_string();
            assert!(refused.contains("owner/repo#12"), "{refused}");
        }
    }
}
