mod described;
mod merged;
mod scratch;
mod shown;
mod trees;

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, bail, ensure};
use lane::{DEFAULT_GIT_LIMIT, Git, StartOn, ToolError};
use serde::Serialize;
use wf::Checkout;

use crate::branch::branch_here;
use crate::brought_in::BaseTold;
use crate::change::{ChangeCheck, look_over_here};
use crate::host::Host;
use crate::host::plain_git::described::Description;
use crate::issue::link::Asked;
use crate::merging::Merging;
use crate::opened::Draft;
use crate::rules::files::{Asks, Contributing, Files, Template, asks};
use crate::rules::{Known, SHORT_COMMIT};
use crate::verb::Said;
use crate::verbs::answer::Settle;
use crate::verbs::base::merge_in;
use crate::verbs::merge::NOT_YET;
use crate::verbs::remarks::List;
use crate::verbs::start::{told, work_start};
use crate::verbs::wait::UntilItNeedsYou;

pub use described::Described;
pub use merged::{MergedHere, merge_here};
pub use shown::BranchShown;
pub(crate) use trees::in_the_way;

const GIT: Git<'static> = Git::limited_to(DEFAULT_GIT_LIMIT);
const HEADS: &str = "refs/heads/";

pub struct PlainGit<'c> {
    pub checkout: &'c Checkout<'c>,
}

struct Branches {
    branch: String,
    head: String,
    base: String,
    base_tip: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RulesHere {
    pub base: String,
    pub commit: String,
    pub templates: Known<Vec<Template>>,
    pub contributing: Known<Option<Contributing>>,
    pub merges_by: String,
}

impl RulesHere {
    fn human(&self) -> String {
        let templates = match &self.templates {
            Known::NotRead(why) => format!("could not be read ({why})"),
            Known::Read(none) if none.is_empty() => String::from("none"),
            Known::Read(templates) => {
                let paths: Vec<&str> = templates.iter().map(|one| one.path.as_str()).collect();
                paths.join(", ")
            }
        };
        let guide = match &self.contributing {
            Known::NotRead(why) => format!("could not be read ({why})"),
            Known::Read(None) => String::from("none"),
            Known::Read(Some(guide)) => guide.path.clone(),
        };
        format!(
            "What this repository asks of a change into {}, from its files at {}. It has no remote, so no host adds rules of its own:\n- description template: {templates}\n- contributing guide: {guide}\n- merging: {}",
            self.base,
            short(&self.commit),
            self.merges_by
        )
    }
}

fn short(commit: &str) -> &str {
    commit.get(..SHORT_COMMIT).unwrap_or(commit)
}

fn commit_of(root: &Path, rev: &str) -> Result<Option<String>, ToolError> {
    let commit = format!("{rev}^{{commit}}");
    let ran = GIT.ran(root, &["rev-parse", "--verify", "--quiet", &commit])?;
    Ok((ran.code == Some(0)).then(|| ran.stdout.trim().to_owned()))
}

fn tip_of(root: &Path, branch: &str) -> anyhow::Result<String> {
    commit_of(root, &format!("{HEADS}{branch}"))?
        .with_context(|| format!("this repository has no branch {branch}"))
}

fn holds(root: &Path, tip: &str, commit: &str) -> Result<bool, ToolError> {
    let args = ["merge-base", "--is-ancestor", commit, tip];
    let ran = GIT.ran(root, &args)?;
    match ran.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(GIT.failed(root, &args, &ran)),
    }
}

fn needs_a_host<T>(what: &str, instead: &str) -> anyhow::Result<T> {
    bail!("{what}, and this repository has no remote, so no host: {instead}")
}

impl PlainGit<'_> {
    fn root(&self) -> &Path {
        self.checkout.root
    }

    fn branch(&self) -> anyhow::Result<String> {
        branch_here(self.root())?
            .context("HEAD is on no branch here: make one with git switch -c NAME")
    }

    fn lands_on(&self) -> &str {
        match self.checkout.default_branch.name.as_str() {
            "" => &self.checkout.starting.repo.branch,
            named => named,
        }
    }

    fn description_of(&self, branch: &str) -> Description {
        Description::of(self.checkout.state_dir, branch)
    }

    fn base_of(&self, branch: &str, asked: Option<&str>) -> anyhow::Result<String> {
        if let Some(asked) = asked {
            return Ok(asked.to_owned());
        }
        let described = self.description_of(branch).read()?;
        Ok(described.map_or_else(|| self.lands_on().to_owned(), |described| described.base))
    }

    fn branches(&self, base: Option<&str>) -> anyhow::Result<Branches> {
        let branch = self.branch()?;
        let base = self.base_of(&branch, base)?;
        ensure!(
            branch != base,
            "{branch} is the branch that changes are merged into: make a branch of its own for the change with git switch -c NAME"
        );
        Ok(Branches {
            head: tip_of(self.root(), &branch)?,
            base_tip: tip_of(self.root(), &base)?,
            branch,
            base,
        })
    }

    fn asks_at(&self, commit: &str) -> Asks {
        asks(&Files::of_this_clone(self.root(), commit))
    }

    fn refuses_a_number(number: Option<u64>) -> anyhow::Result<()> {
        match number {
            None => Ok(()),
            Some(_) => needs_a_host(
                "a pull request's number is a host's",
                "leave the number out, which means the branch checked out here",
            ),
        }
    }
}

impl Host for PlainGit<'_> {
    fn starts(&self, on: StartOn, in_a_new_tree: bool) -> anyhow::Result<Said> {
        let started = work_start(self.checkout, on, in_a_new_tree).begin_without_a_remote()?;
        Said::of(told(&started), &started)
    }

    fn opens(&self, draft: &Draft) -> anyhow::Result<Said> {
        let described = self.describes(draft)?;
        Said::of(described.human(), &described)
    }

    fn shows(&self, number: Option<u64>) -> anyhow::Result<Said> {
        PlainGit::refuses_a_number(number)?;
        let shown = self.shown()?;
        Said::of(shown.human(), &shown)
    }

    fn rules(&self, base: Option<&str>) -> anyhow::Result<Said> {
        let base = match (base, branch_here(self.root())?) {
            (None, Some(branch)) => self.base_of(&branch, None)?,
            (base, _) => base.unwrap_or_else(|| self.lands_on()).to_owned(),
        };
        let commit = tip_of(self.root(), &base)?;
        let Asks {
            templates,
            contributing,
        } = self.asks_at(&commit);
        let rules = RulesHere {
            base,
            commit,
            templates,
            contributing,
            merges_by: String::from(
                "a merge commit, once the factory's checks passed on the merged files",
            ),
        };
        Said::of(rules.human(), &rules)
    }

    fn change(&self, base: Option<&str>, own_checks: &[ChangeCheck]) -> anyhow::Result<Said> {
        let base = match (base, branch_here(self.root())?) {
            (None, Some(branch)) => self.base_of(&branch, None)?,
            (base, _) => base.unwrap_or_else(|| self.lands_on()).to_owned(),
        };
        let tip = tip_of(self.root(), &base)?;
        let change = look_over_here(self.root(), &base, tip, own_checks)?;
        Said::of(change.human(), &change)
    }

    fn brings_in_the_base(&self, base: Option<&str>) -> anyhow::Result<Said> {
        let merge = merge_in(self.checkout);
        let brought = if merge.is_under_way()? {
            merge.finishes(base)?
        } else {
            let Branches { base, .. } = self.branches(base)?;
            merge.brings_in_a_branch_of_this_clone(&base)?
        };
        let told = BaseTold {
            merge: brought,
            pull_requests: BTreeMap::new(),
            notes: Vec::new(),
        };
        Said::of(told.human(), &told)
    }

    fn merges(&self, merging: Merging, number: Option<u64>) -> anyhow::Result<Said> {
        PlainGit::refuses_a_number(number)?;
        let ended = self.merged(merging)?;
        Ok(Said {
            exit: match ended {
                MergedHere::Merged { .. } => 0,
                MergedHere::Checking { .. } => NOT_YET,
            },
            ..Said::of(ended.human(), &ended)?
        })
    }

    fn issue(&self, _: &Asked, _: Option<usize>) -> anyhow::Result<Said> {
        needs_a_host(
            "issues are a host's",
            "ask the person for its text, and begin the work with start and a title",
        )
    }

    fn remarks(&self, _: &List) -> anyhow::Result<Said> {
        needs_a_host(
            "remarks are made on a host",
            "ask the person what they think of the change, and use show for what keeps it from merging",
        )
    }

    fn settles(&self, _: &Settle) -> anyhow::Result<Said> {
        needs_a_host(
            "remarks are made and answered on a host",
            "answer the person in this session, and call open again when the change or its description is new",
        )
    }

    fn waits(&self, _: &UntilItNeedsYou) -> anyhow::Result<Said> {
        needs_a_host(
            "wait listens to a host",
            "call merge, which runs the factory's checks and waits for them, or show for how the branch stands now",
        )
    }
}
