mod commits;
mod files;
mod landed;
pub mod local;
pub mod moved_on;

use std::path::{Path, PathBuf};

use serde::Serialize;
use wf::Checkout;

use crate::change::local::Local;
use crate::text::one_line;

const SHORT_COMMIT: usize = 9;
const SHOWN_OF_ONE_CHECK: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    OnALocalBranch,
    OnAnOpenPullRequest,
    AlreadyOnTheBase,
    ConflictMarkers,
    Large,
    Binary,
    LeadsOut,
    OnlyWhiteSpaceOrMode,
    Ignored,
    Own(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    pub what: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub check: Check,
    #[serde(flatten)]
    pub named: Named,
}

impl Finding {
    fn of(check: Check, what: String, reason: String) -> Finding {
        Finding {
            check,
            named: Named { what, reason },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AddedCommit {
    pub id: String,
    pub subject: String,
}

impl AddedCommit {
    pub(crate) fn listed(id_and_subject: &str) -> AddedCommit {
        let (id, subject) = id_and_subject
            .split_once(' ')
            .unwrap_or((id_and_subject, ""));
        AddedCommit {
            id: id.to_owned(),
            subject: one_line(subject),
        }
    }

    pub fn human(&self) -> String {
        format!("commit {} \"{}\"", short(&self.id), one_line(&self.subject))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HowChanged {
    Added,
    Changed,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangedFile {
    pub path: String,
    pub how: HowChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Branch {
    #[serde(skip)]
    pub root: PathBuf,
    pub base: String,
    pub base_commit: String,
    pub fork_point: String,
    pub head: String,
    pub commits: Vec<AddedCommit>,
    pub files: Vec<ChangedFile>,
}

#[derive(Clone, Copy)]
pub struct ChangeCheck {
    pub name: &'static str,
    pub look: fn(&Branch) -> Result<Vec<Named>, String>,
}

pub trait OwnChecks: 'static {
    const CHECKS: &'static [ChangeCheck];
    const TOUCHES_EVERYTHING: &'static [&'static str] = &[];
}

pub struct NoneOfItsOwn;

impl OwnChecks for NoneOfItsOwn {
    const CHECKS: &'static [ChangeCheck] = &[];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    #[serde(flatten)]
    pub branch: Branch,
    pub findings: Vec<Finding>,
    pub not_looked_at: Vec<String>,
}

#[derive(Default)]
struct Found {
    findings: Vec<Finding>,
    not_looked_at: Vec<String>,
}

impl Found {
    fn takes(&mut self, about: &str, looked: anyhow::Result<Vec<Finding>>) {
        match looked {
            Ok(findings) => self.findings.extend(findings),
            Err(error) => self.leaves_out(format!("{about}: {error:#}")),
        }
    }

    fn leaves_out(&mut self, what: String) {
        self.not_looked_at.push(one_line(&what));
    }
}

pub fn short(commit: &str) -> &str {
    commit.get(..SHORT_COMMIT).unwrap_or(commit)
}

pub fn counted(count: usize, one: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        many => format!("{many} {one}s"),
    }
}

impl Change {
    fn heading(&self) -> String {
        let Branch {
            base,
            base_commit,
            commits,
            files,
            ..
        } = &self.branch;
        let base = format!("{base} at {}", short(base_commit));
        if commits.is_empty() {
            return format!("This branch adds no commit to {base}");
        }
        let adds = format!(
            "{} and {}",
            counted(commits.len(), "commit"),
            counted(files.len(), "file")
        );
        match self.findings.len() {
            0 => format!("Nothing found that does not belong: this branch adds {adds} to {base}"),
            found => format!(
                "This branch adds {adds} to {base}, with {} that may not belong:",
                counted(found, "thing")
            ),
        }
    }

    pub fn human(&self) -> String {
        let mut lines = vec![self.heading()];
        for of_one_check in self.findings.chunk_by(|one, next| one.check == next.check) {
            lines.extend(of_one_check.iter().take(SHOWN_OF_ONE_CHECK).map(
                |Finding { named, .. }| {
                    format!("- {}: {}", one_line(&named.what), one_line(&named.reason))
                },
            ));
            if let Some(more @ 1..) = of_one_check.len().checked_sub(SHOWN_OF_ONE_CHECK) {
                lines.push(format!(
                    "- and {more} more for the same reason as the last, all of them in `pr change --json`"
                ));
            }
        }
        lines.extend(
            self.not_looked_at
                .iter()
                .map(|what| format!("- not looked at: {what}")),
        );
        lines.join("\n")
    }
}

pub fn look_over(
    checkout: &Checkout<'_>,
    base: Option<&str>,
    own_checks: &[ChangeCheck],
) -> anyhow::Result<Change> {
    let (local, not_fetched) = Local::against(checkout.root, base)?;
    looked_over(Some(checkout), &local, not_fetched, own_checks)
}

pub fn look_over_here(
    root: &Path,
    base: &str,
    tip: String,
    own_checks: &[ChangeCheck],
) -> anyhow::Result<Change> {
    let local = Local::against_a_branch_here(root, base, tip)?;
    looked_over(None, &local, None, own_checks)
}

fn looked_over(
    on_github: Option<&Checkout<'_>>,
    local: &Local,
    not_fetched: Option<String>,
    own_checks: &[ChangeCheck],
) -> anyhow::Result<Change> {
    let mut found = Found::default();
    if let Some(why) = not_fetched {
        found.leaves_out(why);
    }
    let changes = local.changes()?;
    let branch = local.branch(&changes)?;
    if !branch.commits.is_empty() {
        if let (None, Some(remote)) = (&local.default_branch, &local.remote) {
            found.leaves_out(format!(
                "commits of the local default branch, because this clone does not know the default branch of {remote}: run git remote set-head {remote} --auto"
            ));
        }
        found.takes(
            "commits of local branches",
            commits::on_a_local_branch(local, &branch.commits),
        );
        if let Some(checkout) = on_github {
            commits::on_an_open_pull_request(checkout, local, &branch.commits, &mut found);
        }
        landed::already_on_the_base(local, &branch.commits, &mut found);
        found.takes(
            "the content of files",
            files::by_content(local, &branch.commits, &changes),
        );
        found.takes("ignored files", files::ignored(local, &changes));
        for own in own_checks {
            let named = (own.look)(&branch).map_err(anyhow::Error::msg);
            let check = Check::Own(own.name.to_owned());
            found.takes(
                own.name,
                named.map(|named| {
                    named
                        .into_iter()
                        .map(|named| Finding {
                            check: check.clone(),
                            named,
                        })
                        .collect()
                }),
            );
        }
    }
    Ok(Change {
        branch,
        findings: found.findings,
        not_looked_at: found.not_looked_at,
    })
}
