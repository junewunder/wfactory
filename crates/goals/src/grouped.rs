use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use wf::{Timestamp, UnitId};

use crate::free_text::{FreeText, Places};
use crate::listing::{Listed, Listing};
use crate::names::{issue_id, titled};
use crate::owner_view::Correction;
use crate::progress::{Progress, Sources};
use crate::work::{UnitWork, Work};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Goals {
    pub repo: String,
    pub read_at: Timestamp,
    pub limit: usize,
    pub complete: bool,
    pub titles_left_out: usize,
    pub goals: Vec<Goal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Goal {
    pub number: u64,
    pub url: String,
    pub title: Option<FreeText>,
    pub reason: Option<FreeText>,
    pub view: Option<String>,
    pub corrections: Vec<Correction<FreeText>>,
    pub issues: Vec<GoalIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoalIssue {
    pub number: u64,
    pub url: String,
    pub title: Option<FreeText>,
    pub state: String,
    pub units: Vec<UnitWork>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
}

impl Goals {
    pub fn of(listing: &Listing, work: &Work, places: &Places) -> Goals {
        let told = |text: &String| FreeText::of(text, places);
        let listed: BTreeMap<&str, &Listed> = listing
            .issues
            .iter()
            .map(|issue| (issue.url.as_str(), issue))
            .collect();
        let mut goals: BTreeMap<(u64, &str), Goal> = BTreeMap::new();
        for issue in listed.values() {
            let (number, url, title) = match &issue.parent {
                Some(parent) => (parent.number, &parent.url, &parent.title),
                None => (issue.number, &issue.url, &issue.title),
            };
            goals
                .entry((number, url))
                .or_insert_with(|| Goal {
                    number,
                    url: url.clone(),
                    title: title.as_ref().map(told),
                    reason: listed
                        .get(url.as_str())
                        .and_then(|goal| goal.reason.as_ref())
                        .map(told),
                    view: None,
                    corrections: Vec::new(),
                    issues: Vec::new(),
                })
                .issues
                .push(GoalIssue {
                    number: issue.number,
                    url: issue.url.clone(),
                    title: issue.title.as_ref().map(told),
                    state: issue.state.clone(),
                    units: work.on(&listing.repo, issue.number).to_vec(),
                    progress: None,
                });
        }
        let mut goals: Vec<Goal> = goals.into_values().collect();
        for goal in &mut goals {
            goal.issues.sort_by_key(|issue| issue.number);
            if !goal.elsewhere() {
                goal.view = Some(work.owner_views.view(goal).to_string());
                goal.corrections = work
                    .owner_views
                    .open_corrections(goal.number)
                    .iter()
                    .map(|correction| correction.told(places))
                    .collect();
            }
        }
        Goals {
            repo: listing.repo.clone(),
            read_at: listing.read_at,
            limit: listing.limit,
            complete: listing.complete(),
            titles_left_out: listed
                .values()
                .filter(|issue| issue.title.is_none())
                .count(),
            goals,
        }
    }

    pub fn with_progress(mut self, sources: &Sources<'_>, places: &Places) -> Goals {
        for issue in self.goals.iter_mut().flat_map(|goal| &mut goal.issues) {
            issue.progress = Some(Progress::of(&issue.url, &issue.units, sources, places));
        }
        self
    }

    pub fn human(&self) -> String {
        let mut lines = vec![format!("Issues of {} read at {}", self.repo, self.read_at)];
        if !self.complete {
            lines.push(format!(
                "This list is incomplete: gh stopped at the limit of {} issues",
                self.limit
            ));
        }
        if self.titles_left_out > 0 {
            lines.push(format!(
                "Text left out because another account wrote or edited it: {} of the issues",
                self.titles_left_out
            ));
        }
        for goal in &self.goals {
            lines.push(String::new());
            lines.push(goal.name());
            lines.extend(goal.reason.iter().map(|reason| format!("  {reason}")));
            lines.extend(
                goal.view
                    .iter()
                    .map(|view| format!("  The operator's view: {}", view.replace('_', " "))),
            );
            lines.extend(
                goal.corrections
                    .iter()
                    .map(|correction| format!("  Open correction: {}", correction.words())),
            );
            for issue in &goal.issues {
                lines.push(format!("  - {}", issue.words()));
                lines.extend(
                    issue
                        .progress
                        .iter()
                        .map(|progress| format!("    {}", progress.words())),
                );
            }
        }
        lines.join("\n")
    }
}

fn repo_url(issue_url: &str) -> &str {
    issue_url
        .rsplit_once("/issues/")
        .map_or(issue_url, |(repo, _)| repo)
}

pub fn goal_in_the_same_repo(issue: (u64, &str), parent: Option<(u64, &str)>) -> Option<u64> {
    let (goal, url) = parent.unwrap_or(issue);
    (repo_url(url) == repo_url(issue.1)).then_some(goal)
}

impl Goal {
    pub(crate) fn elsewhere(&self) -> bool {
        self.issues
            .iter()
            .any(|issue| repo_url(&issue.url) != repo_url(&self.url))
    }

    pub(crate) fn units(&self) -> BTreeSet<UnitId> {
        self.issues
            .iter()
            .flat_map(|issue| &issue.units)
            .map(|work| work.unit)
            .collect()
    }

    pub(crate) fn reference(&self) -> String {
        if self.elsewhere() {
            self.url.clone()
        } else {
            issue_id(self.number)
        }
    }

    pub(crate) fn is_named_by(&self, reference: &str, repo_here: &str) -> bool {
        let mut parts = repo_url(&self.url).rsplit('/');
        let by_url = match (parts.next(), parts.next()) {
            (Some(name), Some(owner)) => format!("{owner}/{name}#{}", self.number),
            _ => return false,
        };
        let here = issue_id(self.number);
        reference.eq_ignore_ascii_case(&by_url)
            || !self.elsewhere()
                && (reference == here
                    || reference.eq_ignore_ascii_case(&format!("{repo_here}{here}")))
    }

    pub(crate) fn name(&self) -> String {
        titled(self.title.as_ref(), &self.reference())
    }
}

impl GoalIssue {
    fn words(&self) -> String {
        let units = if self.units.is_empty() {
            String::from("no unit")
        } else {
            let units: Vec<String> = self.units.iter().map(UnitWork::words).collect();
            units.join("; ")
        };
        format!(
            "{}: {}, {units}",
            titled(self.title.as_ref(), &issue_id(self.number)),
            self.state
        )
    }
}
