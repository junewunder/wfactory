use std::fmt::{self, Display};
use std::path::Path;
use std::str::FromStr;

use anyhow::Context;
use lane::{IssueQueue, IssueRef};
use machines::unit::State;
use tracker::{On, Tracker, UnitId};

use crate::lines_named::LinesNamed;

pub const SPELLINGS: &str = "its id, its key, OWNER/REPO#N or issue:N";
pub const HERE_PREFIX: &str = "issue:";
pub const VALUE_NAME: &str = "UNIT";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitName(Spelled);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Spelled {
    Id(UnitId),
    Key(String),
    Issue(IssueRef),
    IssueHere(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Needed {
    Unit(UnitName),
    Thing(On),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UnitOrIssue {
    Unit(UnitId),
    Issue(String),
}

#[derive(Clone, Copy)]
pub(crate) struct Repositories<'a> {
    pub(crate) issue_queues: &'a [IssueQueue],
    pub(crate) root: Option<&'a Path>,
}

fn issue_of(text: &str) -> Option<IssueRef> {
    let issue = text.strip_prefix(lane::GITHUB_KEY_PREFIX).unwrap_or(text);
    let (repo, number) = issue.rsplit_once('#')?;
    let parts: Vec<&str> = repo.split('/').collect();
    (parts.len() == 2 && parts.iter().all(|part| !part.is_empty())).then_some(())?;
    Some(IssueRef {
        repo: repo.to_owned(),
        number: number.parse().ok()?,
    })
}

impl FromStr for UnitName {
    type Err = String;

    fn from_str(text: &str) -> Result<UnitName, String> {
        if text.trim().is_empty() {
            return Err(format!("a unit is named by {SPELLINGS}"));
        }
        if let Some(number) = text.strip_prefix('#') {
            return Err(format!(
                "{text:?} does not say whose issue it is: write {HERE_PREFIX}{number} for the factory's own repository, or OWNER/REPO#{number}"
            ));
        }
        if let Ok(id) = text.parse() {
            return Ok(UnitName(Spelled::Id(UnitId(id))));
        }
        let here = text
            .strip_prefix(HERE_PREFIX)
            .and_then(|number| number.parse().ok());
        Ok(UnitName(match (here, issue_of(text)) {
            (Some(number), _) => Spelled::IssueHere(number),
            (None, Some(issue)) => Spelled::Issue(issue),
            (None, None) => Spelled::Key(text.to_owned()),
        }))
    }
}

impl Display for UnitName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Spelled::Id(id) => write!(f, "{id}"),
            Spelled::Key(key) => f.write_str(key),
            Spelled::Issue(issue) => write!(f, "{}#{}", issue.repo, issue.number),
            Spelled::IssueHere(number) => write!(f, "{HERE_PREFIX}{number}"),
        }
    }
}

impl FromStr for Needed {
    type Err = String;

    fn from_str(text: &str) -> Result<Needed, String> {
        if tracker::is_spelled_as_no_unit(text) {
            text.parse().map(Needed::Thing)
        } else {
            text.parse().map(Needed::Unit)
        }
    }
}

impl Repositories<'_> {
    fn every(self) -> anyhow::Result<Vec<String>> {
        if self.issue_queues.is_empty() {
            return Ok(Vec::new());
        }
        let root = self.root.context(
            "the factory reads its repository from its git checkout, and this directory is not in one",
        )?;
        let mut repos: Vec<String> = Vec::new();
        for queue in self.issue_queues {
            let repo = (queue.repository)(root)
                .map_err(anyhow::Error::msg)
                .context("cannot read which repository the factory lists issues from")?;
            if !repos.iter().any(|known| known.eq_ignore_ascii_case(&repo)) {
                repos.push(repo);
            }
        }
        Ok(repos)
    }

    fn readable(self) -> Vec<String> {
        self.root.map_or_else(Vec::new, |root| {
            self.issue_queues
                .iter()
                .filter_map(|queue| (queue.repository)(root).ok())
                .collect()
        })
    }

    fn only(self, number: u64) -> anyhow::Result<IssueRef> {
        let name = format!("{HERE_PREFIX}{number}");
        let repos = self
            .every()
            .with_context(|| format!("{name} names no issue here: write OWNER/REPO#{number}"))?;
        match &repos[..] {
            [repo] => Ok(IssueRef {
                repo: repo.clone(),
                number,
            }),
            [] => anyhow::bail!(
                "{name} is an issue of the factory's repository, and no lane known to this command lists GitHub issues: write OWNER/REPO#{number}, or use the factory's own command"
            ),
            several => anyhow::bail!(
                "{name} could be an issue of any of {}: write {}",
                several.join(", "),
                several
                    .iter()
                    .map(|repo| format!("{repo}#{number}"))
                    .collect::<Vec<_>>()
                    .join(" or ")
            ),
        }
    }

    fn as_listed(self, asked: &IssueRef) -> Option<IssueRef> {
        self.readable()
            .into_iter()
            .find(|repo| repo.eq_ignore_ascii_case(&asked.repo))
            .map(|repo| IssueRef {
                repo,
                number: asked.number,
            })
    }
}

impl UnitName {
    pub fn id(&self) -> Option<UnitId> {
        match self.0 {
            Spelled::Id(id) => Some(id),
            Spelled::Key(_) | Spelled::Issue(_) | Spelled::IssueHere(_) => None,
        }
    }

    pub(crate) fn names_an_issue(&self) -> bool {
        matches!(self.0, Spelled::Issue(_) | Spelled::IssueHere(_))
    }

    pub(crate) fn check_whose_issue(&self, repositories: Repositories<'_>) -> anyhow::Result<()> {
        match self.0 {
            Spelled::IssueHere(number) => repositories.only(number).map(drop),
            Spelled::Id(_) | Spelled::Key(_) | Spelled::Issue(_) => Ok(()),
        }
    }

    pub(crate) fn is_any_key(&self) -> bool {
        matches!(self.0, Spelled::Key(_))
    }

    pub(crate) fn as_lines(&self) -> Option<LinesNamed> {
        match &self.0 {
            Spelled::Key(key) => LinesNamed::by(key),
            Spelled::Id(_) | Spelled::Issue(_) | Spelled::IssueHere(_) => None,
        }
    }

    pub(crate) fn unit(
        &self,
        tracker: &Tracker<'_>,
        repositories: Repositories<'_>,
    ) -> anyhow::Result<UnitId> {
        let with_key = |key: &str| tracker.unit_named(key).map(|unit| unit.map(|unit| unit.id));
        let issue = match &self.0 {
            Spelled::Id(id) => return Ok(*id),
            Spelled::Key(key) => {
                return with_key(key)?.with_context(|| {
                    format!("no unit has the key {key:?}: name a unit by {SPELLINGS}")
                });
            }
            Spelled::Issue(issue) => issue.clone(),
            Spelled::IssueHere(number) => repositories.only(*number)?,
        };
        if let Some(id) = with_key(&issue.key())? {
            return Ok(id);
        }
        if let Some(listed) = repositories.as_listed(&issue)
            && let Some(id) = with_key(&listed.key())?
        {
            return Ok(id);
        }
        with_key(&format!("{}#{}", issue.repo, issue.number))?.with_context(|| {
            format!(
                "{}#{} has no unit: no lane has taken it yet",
                issue.repo, issue.number
            )
        })
    }

    pub(crate) fn unit_or_issue(
        &self,
        tracker: &Tracker<'_>,
        repositories: Repositories<'_>,
    ) -> anyhow::Result<UnitOrIssue> {
        let unit = self.unit(tracker, repositories);
        if matches!(self.0, Spelled::Id(_) | Spelled::Key(_)) {
            return unit.map(UnitOrIssue::Unit);
        }
        if let Ok(id) = unit
            && tracker.show(id)?.0.state != State::Dropped
        {
            return Ok(UnitOrIssue::Unit(id));
        }
        if repositories.readable().is_empty() {
            repositories.every()?;
            anyhow::bail!(
                "{self} has no unit, and no lane known to this command lists GitHub issues: use the factory's own command"
            );
        }
        self.issue_key(tracker, repositories)
            .map(UnitOrIssue::Issue)
    }

    pub(crate) fn issue_key(
        &self,
        tracker: &Tracker<'_>,
        repositories: Repositories<'_>,
    ) -> anyhow::Result<String> {
        match &self.0 {
            Spelled::Issue(asked) => match repositories.as_listed(asked) {
                Some(listed) => Ok(listed.key()),
                None => match &repositories.readable()[..] {
                    [] => Ok(asked.key()),
                    repos => anyhow::bail!(
                        "no lane of this factory takes issues of {}: they come from {}",
                        asked.repo,
                        repos.join(", ")
                    ),
                },
            },
            Spelled::IssueHere(number) => Ok(repositories.only(*number)?.key()),
            Spelled::Id(_) | Spelled::Key(_) => {
                let id = self.unit(tracker, repositories)?;
                let (unit, _) = tracker.show(id)?;
                unit.key
                    .filter(|key| lane::issue_of_key(key).is_some())
                    .with_context(|| {
                        format!(
                            "{:?} (unit {id}) is no GitHub issue's unit, and a factory's hold keeps back only issues",
                            unit.title
                        )
                    })
            }
        }
    }
}

#[cfg(test)]
mod tests;
