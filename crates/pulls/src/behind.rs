use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, bail};
use lane::{BaseMerge, TouchesEverything};
use serde::Serialize;
use wf::Checkout;

use crate::branch::{base_of_the_pull_request, branch_here, not_committed};
use crate::change::local::Local;
use crate::change::{AddedCommit, counted, short};
use crate::rules::Known;
use crate::rules::branch::wants_it_up_to_date;
use crate::text::one_line;

const SHOWN_OF_ONE_LIST: usize = 20;
const NO_PROOF: &str = "Files that do not overlap are no proof that the two changes fit together: only the checks on both together show that.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeTheBase {
    Must,
    Should,
    NeedNot,
    NotKnown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Touched {
    pub path: String,
    pub in_this_change: bool,
    pub touches_everything: bool,
    pub by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Behind {
    pub merge_the_base: MergeTheBase,
    pub base: String,
    pub base_commit: String,
    pub head: String,
    pub new_commits: Vec<AddedCommit>,
    pub conflicts: Vec<String>,
    pub wants_up_to_date: Option<Known<bool>>,
    pub touched: Vec<Touched>,
    pub factory_names_paths: bool,
    pub not_committed: Vec<String>,
}

fn at_most<T>(items: &[T], line: impl Fn(&T) -> String) -> Vec<String> {
    let mut lines: Vec<String> = items.iter().take(SHOWN_OF_ONE_LIST).map(line).collect();
    if let Some(more @ 1..) = items.len().checked_sub(SHOWN_OF_ONE_LIST) {
        lines.push(format!(
            "- and {more} more, all of them in `pr behind --json`"
        ));
    }
    lines
}

impl Touched {
    fn human(&self) -> String {
        let why = match (self.in_this_change, self.touches_everything) {
            (true, true) => {
                "this change touches it too, and the factory named it as touching everything"
            }
            (true, false) => "this change touches it too",
            (false, _) => "the factory named it as touching everything",
        };
        let by: Vec<&str> = self.by.iter().map(|commit| short(commit)).collect();
        let by = match by.as_slice() {
            [] => String::new(),
            by => format!(" (by {})", by.join(", ")),
        };
        format!("- {}: {why}{by}", one_line(&self.path))
    }
}

impl Behind {
    fn judged(&self) -> MergeTheBase {
        match &self.wants_up_to_date {
            None => MergeTheBase::NeedNot,
            Some(Known::Read(true)) => MergeTheBase::Must,
            Some(_) if !self.conflicts.is_empty() => MergeTheBase::Must,
            Some(_) if !self.touched.is_empty() => MergeTheBase::Should,
            Some(Known::NotRead(_)) => MergeTheBase::NotKnown,
            Some(Known::Read(false)) => MergeTheBase::NeedNot,
        }
    }

    fn heading(&self) -> String {
        let base = &self.base;
        let at = format!("{base} at {}", short(&self.base_commit));
        if self.new_commits.is_empty() {
            return format!("Need not merge the base: this branch already holds all of {at}.");
        }
        let since = format!(
            "{at} has {} not in this branch",
            counted(self.new_commits.len(), "commit")
        );
        match self.merge_the_base {
            MergeTheBase::Must => {
                let conflict = (!self.conflicts.is_empty())
                    .then(|| String::from("the two conflict in the files below"));
                let rules = matches!(self.wants_up_to_date, Some(Known::Read(true))).then(|| {
                    format!("the rules of {base} take only branches that are up to date with it")
                });
                let why: Vec<String> = conflict.into_iter().chain(rules).collect();
                format!("Must merge the base: {}. {since}.", why.join(", and "))
            }
            MergeTheBase::Should => format!(
                "Should merge the base: its new commits touch {} that this change touches or that the factory named as touching everything. {since}.",
                counted(self.touched.len(), "file")
            ),
            MergeTheBase::NeedNot => format!(
                "Need not merge the base: nothing conflicts, its rules do not ask for it, and its new commits touch {}. {since}.",
                self.what_they_leave_alone()
            ),
            MergeTheBase::NotKnown => format!(
                "Cannot tell whether the base must be merged: {}. Nothing conflicts, and its new commits touch {}. {since}.",
                self.rules_not_read().unwrap_or_default(),
                self.what_they_leave_alone()
            ),
        }
    }

    fn what_they_leave_alone(&self) -> &'static str {
        match self.factory_names_paths {
            true => "no file of this change and none that the factory named as touching everything",
            false => {
                "no file of this change (this factory named no paths as touching everything, such as a lock file)"
            }
        }
    }

    fn rules_not_read(&self) -> Option<String> {
        match &self.wants_up_to_date {
            Some(Known::NotRead(why)) => Some(format!(
                "whether the rules of {} want this branch up to date could not be read ({why})",
                self.base
            )),
            _ => None,
        }
    }

    pub fn human(&self) -> String {
        let mut lines = vec![self.heading()];
        let mut listed = |heading: &str, items: Vec<String>| {
            if !items.is_empty() {
                lines.push(heading.to_owned());
                lines.extend(items);
            }
        };
        listed(
            "Files that conflict:",
            at_most(&self.conflicts, |file| format!("- {}", one_line(file))),
        );
        listed(
            "Files the new commits touch that matter here:",
            at_most(&self.touched, Touched::human),
        );
        listed(
            "New commits of the base, newest first:",
            at_most(&self.new_commits, |commit| {
                format!("- {} {}", short(&commit.id), one_line(&commit.subject))
            }),
        );
        if self.merge_the_base == MergeTheBase::NeedNot && !self.new_commits.is_empty() {
            lines.push(NO_PROOF.to_owned());
        }
        if matches!(
            self.merge_the_base,
            MergeTheBase::Must | MergeTheBase::Should
        ) && let Some(why) = self.rules_not_read()
        {
            lines.push(format!("Note: {why}."));
        }
        if !self.not_committed.is_empty() {
            lines.push(format!(
                "Note: only commits were compared, so {} with changes that are not committed may be missing here.",
                counted(self.not_committed.len(), "file")
            ));
        }
        lines.join("\n")
    }
}

fn conflicts(local: &Local) -> anyhow::Result<Vec<String>> {
    let args = [
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--no-messages",
        "-z",
        &local.head,
        &local.base_commit,
    ];
    let ran = local.git.ran(&local.root, &args)?;
    match ran.code {
        Some(0) => Ok(Vec::new()),
        Some(1) => {
            let tree_then_files = ran.stdout.split_terminator('\0');
            let files: Vec<String> = tree_then_files.skip(1).map(str::to_owned).collect();
            if files.is_empty() {
                bail!("git finds a conflict with {} and names no file", local.base);
            }
            Ok(files)
        }
        _ => bail!(
            "git cannot tell whether this branch conflicts with {}: {}",
            local.base,
            ran.stderr.trim()
        ),
    }
}

fn touched(
    local: &Local,
    new_commits: &[AddedCommit],
    everything: &TouchesEverything,
) -> anyhow::Result<Vec<Touched>> {
    let of_this_change: BTreeSet<String> = local
        .changes()?
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    let mut by_path: BTreeMap<String, Vec<String>> = local
        .between(&local.fork_point, &local.base_commit)?
        .into_iter()
        .map(|entry| (entry.path, Vec::new()))
        .collect();
    for (commit, entry) in local.by_commit(new_commits)? {
        by_path.entry(entry.path).or_default().push(commit);
    }
    Ok(by_path
        .into_iter()
        .map(|(path, by)| Touched {
            in_this_change: of_this_change.contains(&path),
            touches_everything: everything.names(&path),
            path,
            by,
        })
        .filter(|touched| touched.in_this_change || touched.touches_everything)
        .collect())
}

fn new_commits(local: &Local) -> anyhow::Result<Vec<AddedCommit>> {
    let without_the_branch = format!("^{}", local.head);
    let listed = local.run(&[
        "rev-list",
        "--topo-order",
        "--no-commit-header",
        "--format=%H %s",
        &local.base_commit,
        &without_the_branch,
    ])?;
    Ok(listed.lines().map(AddedCommit::listed).collect())
}

fn base_meant(checkout: &Checkout<'_>, asked: Option<&str>) -> anyhow::Result<String> {
    if let Some(asked) = asked {
        return Ok(asked.to_owned());
    }
    let branch = branch_here(checkout.root)?
        .context("HEAD is on no branch here, so name the base with --base")?;
    let of_the_pull_request = base_of_the_pull_request(checkout, &branch).with_context(|| {
        format!("cannot tell which branch {branch} is to merge into, so name it with --base")
    })?;
    Ok(of_the_pull_request.unwrap_or_else(|| checkout.default_branch.name.clone()))
}

pub fn compared(
    checkout: &Checkout<'_>,
    asked: Option<&str>,
    touches_everything: &[&str],
) -> anyhow::Result<Behind> {
    let everything = TouchesEverything::new(touches_everything.iter().copied())?;
    if BaseMerge::in_checkout(checkout.root, &checkout.default_branch.resolvers).is_under_way()? {
        bail!("a merge of the base is under way here: finish it or undo it with pr base first");
    }
    let base = base_meant(checkout, asked)?;
    let (local, not_fetched) =
        Local::against_remote(checkout.root, &checkout.default_branch.remote, Some(&base))?;
    if let Some(why) = not_fetched {
        bail!("cannot tell {why}");
    }
    let new_commits = new_commits(&local)?;
    let mut behind = Behind {
        merge_the_base: MergeTheBase::NeedNot,
        base: local.base.clone(),
        base_commit: local.base_commit.clone(),
        head: local.head.clone(),
        conflicts: Vec::new(),
        wants_up_to_date: None,
        touched: Vec::new(),
        factory_names_paths: !everything.names_none(),
        not_committed: not_committed(&local.root)?,
        new_commits,
    };
    if !behind.new_commits.is_empty() {
        let gh = checkout.gh.asking_about(crate::NAME, ["behind"]);
        behind.conflicts = conflicts(&local)?;
        behind.wants_up_to_date = Some(wants_it_up_to_date(&gh, &local.root, &base).into());
        behind.touched = touched(&local, &behind.new_commits, &everything)?;
    }
    behind.merge_the_base = behind.judged();
    Ok(behind)
}
