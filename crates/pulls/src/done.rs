pub mod asked;
pub mod found;
pub mod here;
mod named;
mod notes;

use lane::{BranchTree, Gh, Issues, TreeKept, TreesOnBranch};
use serde::Serialize;
use tracker::BRANCH_PREFIX;

use crate::done::asked::{Merged, Stands};
use crate::done::here::{Here, LocalBranch, Remote, Side, quoted, short, some_of};
use crate::left::LeftNotes;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Issue,
    Note,
    WorkTree,
    LocalBranch,
    RemoteBranch,
    Base,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fate {
    Did,
    Would,
    Kept,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoneLine {
    pub part: Part,
    pub fate: Fate,
    pub what: String,
    pub later: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Done {
    pub number: u64,
    pub url: String,
    pub base: String,
    pub lines: Vec<DoneLine>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Every {
    pub doing: bool,
    pub pull_requests: Vec<Done>,
    pub not_read: Vec<String>,
}

impl DoneLine {
    fn human(&self) -> String {
        let how = match self.fate {
            Fate::Did => "",
            Fate::Would => "would: ",
            Fate::Kept => "kept: ",
            Fate::Failed => "failed: ",
        };
        let later = self.later.as_ref();
        let later = later.map(|later| format!("\n  later: {later}"));
        format!("- {how}{}{}", self.what, later.unwrap_or_default())
    }
}

impl Done {
    pub fn failed(&self) -> bool {
        self.lines.iter().any(|line| line.fate == Fate::Failed)
    }

    pub fn human(&self) -> String {
        let nothing = match self.lines.is_empty() {
            true => ", and nothing is left to do",
            false => "",
        };
        let heading = format!(
            "#{} is merged into {}{nothing}. {}",
            self.number, self.base, self.url
        );
        let lines = self.lines.iter().map(DoneLine::human);
        [heading]
            .into_iter()
            .chain(lines)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Every {
    pub fn failed(&self) -> bool {
        !self.not_read.is_empty() || self.pull_requests.iter().any(Done::failed)
    }

    pub fn human(&self) -> String {
        let mut parts: Vec<String> = self.pull_requests.iter().map(Done::human).collect();
        parts.extend(
            self.not_read
                .iter()
                .map(|why| format!("could not be read: {why}")),
        );
        if parts.is_empty() {
            return String::from("No merged pull request has a branch here");
        }
        if !self.doing {
            parts.push(String::from(
                "Nothing was changed. With yes, it does this and looks at each thing again first",
            ));
        }
        parts.join("\n")
    }
}

pub struct Finishing<'f, 'h> {
    gh: &'f Gh,
    here: &'f mut Here<'h>,
    merged: &'f Merged,
    left_notes: LeftNotes,
    doing: bool,
    lines: Vec<DoneLine>,
}

impl<'f, 'h> Finishing<'f, 'h> {
    pub fn new(
        gh: &'f Gh,
        here: &'f mut Here<'h>,
        merged: &'f Merged,
        left_notes: LeftNotes,
        doing: bool,
    ) -> Finishing<'f, 'h> {
        Finishing {
            gh,
            here,
            merged,
            left_notes,
            doing,
            lines: Vec::new(),
        }
    }

    pub fn done(self) -> Done {
        Done {
            number: self.merged.number,
            url: self.merged.url.clone(),
            base: self.merged.base_ref_name.clone(),
            lines: self.lines,
        }
    }

    pub fn all_but_the_base(&mut self) {
        for (part, result) in [
            (Part::Issue, self.issues()),
            (Part::Note, self.notes()),
            (Part::LocalBranch, self.branches()),
        ] {
            if let Err(error) = result {
                self.says(part, Fate::Failed, format!("{error:#}"), None);
            }
        }
    }

    pub fn base(&mut self) {
        if let Err(error) = self.brings_the_base_up() {
            let what = format!("{}: {error:#}", self.merged.base_ref_name);
            self.says(Part::Base, Fate::Failed, what, None);
        }
    }

    fn says(&mut self, part: Part, fate: Fate, what: String, later: Option<String>) {
        if self.doing {
            tracing::info!(
                name: "pr.finished",
                number = self.merged.number,
                part = ?part,
                fate = ?fate,
                what,
                "pr.finished"
            );
        }
        self.lines.push(DoneLine {
            part,
            fate,
            what,
            later,
        });
    }

    fn keeps(&mut self, part: Part, what: String, later: Option<String>) {
        self.says(part, Fate::Kept, what, later);
    }

    fn issues(&mut self) -> anyhow::Result<()> {
        let merged = self.merged;
        let repository = &merged.repository;
        let linked = merged.closing_issues_references.nodes.iter().flatten();
        let mut numbers = named::closed_by(&merged.body, &merged.url);
        for issue in linked {
            let of = &issue.repository.name_with_owner;
            if of.eq_ignore_ascii_case(repository) {
                numbers.push(issue.number);
            } else if issue.state == "OPEN" {
                self.keeps(
                    Part::Issue,
                    format!("issue {of}#{} is of another repository", issue.number),
                    Some(format!("gh issue close {} --repo {of}", issue.number)),
                );
            }
        }
        numbers.sort_unstable();
        numbers.dedup();
        for number in numbers {
            if let Err(error) = self.issue(number) {
                self.says(
                    Part::Issue,
                    Fate::Failed,
                    format!("issue #{number}: {error:#}"),
                    None,
                );
            }
        }
        Ok(())
    }

    fn issue(&mut self, number: u64) -> anyhow::Result<()> {
        let Merged {
            repository,
            base_ref_name: base,
            merged_at,
            ..
        } = self.merged;
        match asked::issue(self.gh, self.here.root(), number)? {
            Stands::NoOpenIssue => return Ok(()),
            Stands::Open { reopened_at } if reopened_at > *merged_at => {
                self.keeps(
                    Part::Issue,
                    format!("issue #{number} was reopened after the merge"),
                    None,
                );
                return Ok(());
            }
            Stands::Open { .. } => {}
        }
        if !self.doing {
            self.says(
                Part::Issue,
                Fate::Would,
                format!("close issue #{number}"),
                None,
            );
            return Ok(());
        }
        let comment = format!("#{} was merged into {base}.", self.merged.number);
        Issues::new(self.gh, self.here.root(), repository).close(number, &comment)?;
        self.says(
            Part::Issue,
            Fate::Did,
            format!("closed issue #{number}"),
            None,
        );
        Ok(())
    }

    fn branches(&mut self) -> anyhow::Result<()> {
        let merged = self.merged;
        let local = self.here.branches_of(merged)?;
        let remote = match self.remote_with_the_branch() {
            Ok(remote) => remote,
            Err(error) => {
                self.says(
                    Part::RemoteBranch,
                    Fate::Failed,
                    format!("branch {}: {error:#}", merged.head_ref_name),
                    None,
                );
                None
            }
        };
        if local.is_empty() && remote.is_none() {
            return Ok(());
        }
        if let Some(why) = self.stays_in_use()? {
            let what = format!("branch {} {why}", merged.head_ref_name);
            self.keeps(Part::LocalBranch, what, None);
            return Ok(());
        }
        let mut remote_stays = None;
        for branch in local {
            let finished = match self.here.trees_on(&branch.name) {
                Ok(trees) => {
                    let of_wf = |tree: &BranchTree| tree.kept == Some(TreeKept::OfWf);
                    if let Some(tree) = trees.trees.iter().find(|tree| of_wf(tree)) {
                        remote_stays = Some(format!(
                            "the factory's own work tree {} has it checked out here",
                            tree.path.display()
                        ));
                    }
                    self.local(&branch, &trees)
                }
                Err(error) => {
                    remote_stays.get_or_insert_with(|| {
                        String::from("the work trees that have it checked out here were not read")
                    });
                    Err(error)
                }
            };
            if let Err(error) = finished {
                let what = format!("branch {}: {error:#}", branch.name);
                self.says(Part::LocalBranch, Fate::Failed, what, None);
            }
        }
        let Some((remote, tip)) = remote else {
            return Ok(());
        };
        let on = format!("branch {} on {}", merged.head_ref_name, remote.name);
        if let Some(why) = remote_stays {
            self.keeps(Part::RemoteBranch, format!("{on}: {why}"), None);
        } else if let Err(error) = self.remote(&remote, &tip) {
            let what = format!("{on}: {error:#}");
            self.says(Part::RemoteBranch, Fate::Failed, what, None);
        }
        Ok(())
    }

    fn remote_with_the_branch(&mut self) -> anyhow::Result<Option<(Remote, String)>> {
        let merged = self.merged;
        let Some(head) = &merged.head_repository else {
            return Ok(None);
        };
        let of = &head.name_with_owner;
        let Some(remote) = self.here.remote_of(of, Side::Push)? else {
            return Ok(None);
        };
        let tip = self
            .here
            .tip_on(&remote, Side::Push, &merged.head_ref_name)?;
        Ok(tip.map(|tip| (remote, tip)))
    }

    fn stays_in_use(&self) -> anyhow::Result<Option<String>> {
        let merged = self.merged;
        let head = &merged.head_ref_name;
        if head.starts_with(BRANCH_PREFIX) {
            return Ok(Some(String::from(
                "is of a unit of the factory, which tidies up after itself",
            )));
        }
        if merged.head_is_a_default_branch() {
            return Ok(Some(String::from("is a default branch")));
        }
        asked::other_use_of_the_head(self.gh, self.here.root(), merged)
    }

    fn local(&mut self, branch: &LocalBranch, trees: &TreesOnBranch) -> anyhow::Result<()> {
        let name = &branch.name;
        let Some(beyond) = self.here.commits_beyond(&branch.tip, self.merged)? else {
            let what = format!(
                "branch {name}: the commit #{} ended at, {}, could not be fetched to compare it with",
                self.merged.number,
                short(&self.merged.head_ref_oid)
            );
            self.keeps(Part::LocalBranch, what, None);
            return Ok(());
        };
        if !beyond.is_empty() {
            let what = format!(
                "branch {name} has {} that #{} did not have: {}",
                counted(beyond.len()),
                self.merged.number,
                some_of(&beyond)
            );
            self.keeps(Part::LocalBranch, what, None);
            return Ok(());
        }
        let mut held = false;
        for tree in &trees.trees {
            let path = tree.path.display();
            let kept = match (&tree.kept, self.doing) {
                (Some(kept), _) => Some(kept.clone()),
                (None, true) => self.here.remove_tree(name, tree)?,
                (None, false) => None,
            };
            if let Some(kept) = kept {
                held = true;
                let main = quoted(&trees.main.to_string_lossy());
                let mut what = format!("work tree {path} on branch {name}: {kept}");
                let later = match kept {
                    TreeKept::Main => Some(format!(
                        "git -C {main} switch {} && git -C {main} update-ref -d {} {}",
                        quoted(&self.merged.base_ref_name),
                        quoted(&format!("refs/heads/{name}")),
                        branch.tip
                    )),
                    TreeKept::AskedFromIt { holds } | TreeKept::InUse { holds, .. }
                        if !holds.is_empty() =>
                    {
                        what.push_str(
                            ". Save or discard that, then ask for this again from another folder",
                        );
                        None
                    }
                    TreeKept::AskedFromIt { .. } | TreeKept::InUse { .. } => Some(format!(
                        "git -C {main} worktree remove {} && git -C {main} update-ref -d {} {}",
                        quoted(&tree.path.to_string_lossy()),
                        quoted(&format!("refs/heads/{name}")),
                        branch.tip
                    )),
                    TreeKept::OfWf | TreeKept::Locked { .. } | TreeKept::Holds { .. } => None,
                };
                self.keeps(Part::WorkTree, what, later);
                continue;
            }
            let ignored = match tree.ignored.is_empty() {
                true => String::new(),
                false => format!(" with its ignored files: {}", some_of(&tree.ignored)),
            };
            let (fate, did) = self.did("removed", "remove");
            self.says(
                Part::WorkTree,
                fate,
                format!("{did} work tree {path}{ignored}"),
                None,
            );
        }
        if held {
            return Ok(());
        }
        if self.doing {
            self.here.delete(branch)?;
        }
        let (fate, did) = self.did("deleted", "delete");
        let what = format!("{did} branch {name} here, at {}", short(&branch.tip));
        self.says(Part::LocalBranch, fate, what, None);
        Ok(())
    }

    fn did(&self, did: &'static str, would: &'static str) -> (Fate, &'static str) {
        match self.doing {
            true => (Fate::Did, did),
            false => (Fate::Would, would),
        }
    }

    fn remote(&mut self, remote: &Remote, tip: &str) -> anyhow::Result<()> {
        let merged = self.merged;
        let on = format!("branch {} on {}", merged.head_ref_name, remote.name);
        if !merged.is_by_the_viewer() {
            let what = format!("{on}: another account opened #{}", merged.number);
            self.keeps(Part::RemoteBranch, what, None);
            return Ok(());
        }
        if tip != merged.head_ref_oid {
            let what = format!(
                "{on} is at {}, and #{} ended at {}",
                short(tip),
                merged.number,
                short(&merged.head_ref_oid)
            );
            self.keeps(Part::RemoteBranch, what, None);
            return Ok(());
        }
        if self.doing {
            self.here.delete_on(remote, &merged.head_ref_name, tip)?;
        }
        let (fate, did) = self.did("deleted", "delete");
        let what = format!("{did} {on}, at {}", short(tip));
        self.says(Part::RemoteBranch, fate, what, None);
        Ok(())
    }

    fn brings_the_base_up(&mut self) -> anyhow::Result<()> {
        let base = &self.merged.base_ref_name;
        if base.starts_with(BRANCH_PREFIX) || self.here.tip_here(base)?.is_none() {
            return Ok(());
        }
        let repository = &self.merged.repository;
        let Some(remote) = self.here.remote_of(repository, Side::Fetch)? else {
            let what = format!("branch {base} here: no remote of this checkout is {repository}");
            self.keeps(Part::Base, what, None);
            return Ok(());
        };
        if !self.doing {
            let what = format!("bring branch {base} here up to {}", remote.name);
            self.says(Part::Base, Fate::Would, what, None);
            return Ok(());
        }
        match self.here.bring_up(&remote, base)? {
            here::Brought::WasThere => {}
            here::Brought::To(tip) => {
                let what = format!(
                    "brought branch {base} here up to {}, at {}",
                    remote.name,
                    short(&tip)
                );
                self.says(Part::Base, Fate::Did, what, None);
            }
            here::Brought::Not(why) => {
                self.keeps(Part::Base, format!("branch {base} here: {why}"), None);
            }
        }
        Ok(())
    }
}

fn counted(commits: usize) -> String {
    match commits {
        1 => String::from("1 commit"),
        many => format!("{many} commits"),
    }
}
