use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Serialize;
use store::Store;

use super::Factory;
use crate::cli::{FiledSince, UnapprovedArgs};
use crate::commands::{DATABASE_FILE, table};
use crate::output::{Output, Render};

#[derive(Debug, Serialize)]
pub(super) struct UnapprovedShown {
    since: Option<Timestamp>,
    pub(super) repositories: Vec<InRepository>,
}

#[derive(Debug, Serialize)]
pub(super) struct InRepository {
    repo: String,
    labels: Vec<&'static str>,
    pub(super) complete: bool,
    incomplete_because: Option<String>,
    pub(super) issues: Vec<Listed>,
    approve_with: Vec<String>,
}

#[derive(Debug, Serialize)]
pub(super) struct Listed {
    pub(super) number: u64,
    title: String,
    labels: Vec<String>,
    filed_at: Timestamp,
    blocked_by: Vec<String>,
    blockers_unread: bool,
    unit: Option<HadUnit>,
}

#[derive(Debug, Serialize)]
struct HadUnit {
    id: i64,
    state: String,
}

impl Factory {
    pub(super) fn unapproved(
        &self,
        args: &UnapprovedArgs,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let root = crate::logging::git_toplevel().context(
            "unapproved lists the issues of the repository its checkout names, and this directory is not in a git checkout: run it from the factory's checkout",
        )?;
        out.show(&self.unapproved_in(&root, args, state_dir, clock())?)?;
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn unapproved_in(
        &self,
        root: &Path,
        args: &UnapprovedArgs,
        state_dir: &Path,
        now: Timestamp,
    ) -> anyhow::Result<UnapprovedShown> {
        let mut queues: BTreeMap<String, Vec<lane::IssueQueue>> = BTreeMap::new();
        for queue in self.issue_queues() {
            let repo = (queue.repository)(root).map_err(anyhow::Error::msg)?;
            queues.entry(repo).or_default().push(queue);
        }
        anyhow::ensure!(
            !queues.is_empty(),
            "{} has no issue lane, so no label approves an issue for its lanes: a factory gets one with Factory::issue_lane",
            self.name
        );
        let database = state_dir.join(DATABASE_FILE);
        let store = database
            .try_exists()?
            .then(|| Store::open_to_read(&database))
            .transpose()
            .with_context(|| format!("cannot read the state at {}", database.display()))?;
        let since = match args.since {
            None => None,
            Some(FiledSince::Time(since)) => Some(
                since
                    .at(now, &TimeZone::system())
                    .map_err(anyhow::Error::msg)?,
            ),
            Some(FiledSince::TheRunBegan) => {
                let run = match &store {
                    Some(store) => tracker::open_run_in(store.sql()?)?,
                    None => None,
                };
                let run = run.context(
                    "no run is open, so there is no start to list issues since: give a time, such as --since 8h",
                )?;
                Some(run.started_at)
            }
        };
        let repositories = queues
            .into_iter()
            .map(|(repo, queues)| self.unapproved_of(root, repo, &queues, since, store.as_ref()))
            .collect::<anyhow::Result<_>>()?;
        Ok(UnapprovedShown {
            since,
            repositories,
        })
    }

    fn unapproved_of(
        &self,
        root: &Path,
        repo: String,
        queues: &[lane::IssueQueue],
        since: Option<Timestamp>,
        store: Option<&Store>,
    ) -> anyhow::Result<InRepository> {
        let read = lane::Issues::new(&self.gh, root, &repo).unapproved(queues, since)?;
        let mut labels: Vec<&str> = queues.iter().map(|queue| queue.label).collect();
        labels.sort_unstable();
        labels.dedup();
        let issues = read
            .issues
            .into_iter()
            .map(|issue| {
                let key = lane::issue_key(&repo, issue.number);
                let unit = match store {
                    Some(store) => tracker::last_unit_under(store.sql()?, &key)?,
                    None => None,
                };
                Ok(Listed {
                    number: issue.number,
                    title: issue.title,
                    labels: issue.labels,
                    filed_at: issue.filed_at,
                    blocked_by: issue.blocked_by,
                    blockers_unread: issue.blockers_unread,
                    unit: unit.map(|unit| HadUnit {
                        id: unit.id.0,
                        state: unit.state.to_string(),
                    }),
                })
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(InRepository {
            approve_with: labels.iter().map(|label| approves(&repo, label)).collect(),
            repo,
            labels,
            complete: read.incomplete.is_none(),
            incomplete_because: read.incomplete,
            issues,
        })
    }
}

fn approves(repo: &str, label: &str) -> String {
    let words = [
        "gh",
        "issue",
        "edit",
        "NUMBER",
        "--repo",
        repo,
        "--add-label",
        label,
    ];
    lane::shell_join(&words.map(str::to_owned))
}

fn minute(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

impl Listed {
    fn row(&self) -> [String; 6] {
        let mut blocked = match self.blocked_by.as_slice() {
            [] => Vec::new(),
            by => vec![format!("blocked by {}", by.join(", "))],
        };
        if self.blockers_unread {
            blocked.push(String::from("not every blocker could be read"));
        }
        if blocked.is_empty() {
            blocked.push(String::from("not blocked"));
        }
        [
            format!("#{}", self.number),
            minute(self.filed_at),
            match self.labels.as_slice() {
                [] => String::from("no label"),
                labels => labels.join(", "),
            },
            blocked.join("; "),
            match &self.unit {
                Some(unit) => format!("had unit {} ({})", unit.id, unit.state),
                None => String::from("no unit yet"),
            },
            self.title.clone(),
        ]
    }
}

impl InRepository {
    fn human(&self, since: Option<Timestamp>) -> String {
        let filed = since.map_or_else(String::new, |since| {
            format!(" filed since {}", minute(since))
        });
        let count = match self.issues.len() {
            0 => String::from("no open issue"),
            1 => String::from("1 open issue"),
            n => format!("{n} open issues"),
        };
        let mut lines = vec![format!(
            "{}: {count}{filed} without the label {}",
            self.repo,
            self.labels.join(" or ")
        )];
        if !self.issues.is_empty() {
            let rows: Vec<_> = self.issues.iter().map(Listed::row).collect();
            lines.push(table(&rows));
        }
        if let Some(why) = &self.incomplete_because {
            lines.push(format!("incomplete, there may be more: {why}"));
        }
        if !self.issues.is_empty() {
            lines.push(String::from(
                "to approve, put the numbers you choose, with spaces between them, in place of NUMBER:",
            ));
            lines.extend(self.approve_with.iter().cloned());
        }
        lines.join("\n")
    }
}

impl Render for UnapprovedShown {
    fn human(&self) -> String {
        self.repositories
            .iter()
            .map(|repository| repository.human(self.since))
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}
