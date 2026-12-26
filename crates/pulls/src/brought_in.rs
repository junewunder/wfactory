use std::collections::BTreeMap;
use std::path::Path;

use lane::{
    BaseBroughtIn, BaseCommit, BaseUndone, BroughtIn, Gh, GoneName, LeftFile, LookAt, Side,
};
use serde::{Deserialize, Serialize};

use crate::reading::{Nodes, OfRepository, asked};
use crate::text::one_line;

const SHORT_COMMIT: usize = 9;
const MERGED: &str = "MERGED";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullRequest {
    id: String,
    number: u64,
    title: String,
    url: String,
    state: String,
    base_ref_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    associated_pull_requests: Option<Nodes<PullRequest>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergedBy {
    pub number: u64,
    pub url: String,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BaseTold {
    #[serde(flatten)]
    pub merge: BaseBroughtIn,
    pub pull_requests: BTreeMap<String, MergedBy>,
    pub notes: Vec<String>,
}

fn commits_of(merge: &BaseBroughtIn) -> impl Iterator<Item = &BaseCommit> {
    let files: &[LeftFile] = match &merge.now {
        BroughtIn::Left { files, .. } => files,
        BroughtIn::AlreadyThere | BroughtIn::Merged { .. } => &[],
    };
    files
        .iter()
        .filter_map(|left| left.base_commits.as_ref())
        .flat_map(|commits| &commits.newest)
}

fn pull_requests_of(
    gh: &Gh,
    root: &Path,
    merge: &BaseBroughtIn,
) -> anyhow::Result<BTreeMap<String, MergedBy>> {
    let mut commits: Vec<&str> = commits_of(merge).map(|one| one.commit.as_str()).collect();
    commits.sort_unstable();
    commits.dedup();
    if commits.is_empty() {
        return Ok(BTreeMap::new());
    }
    let objects: String = commits
        .iter()
        .map(|commit| {
            format!(
                " c{commit}:object(expression:\"{commit}\"){{...on Commit{{associatedPullRequests(first:5){{nodes{{id number title url state baseRefName}}}}}}}}"
            )
        })
        .collect();
    let query = format!(
        "query=query PullRequestsOfCommits($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{objects}}}}}"
    );
    let answer: OfRepository<BTreeMap<String, Option<Commit>>> = asked(gh, root, &query, &[], &[])?;
    let into = |pull: &PullRequest| merge.base.ends_with(&format!("/{}", pull.base_ref_name));
    let found: Vec<(String, PullRequest)> = answer
        .repository
        .into_iter()
        .filter_map(|(name, commit)| {
            let mut pulls: Vec<PullRequest> = commit?
                .associated_pull_requests?
                .nodes
                .into_iter()
                .flatten()
                .filter(|pull| pull.state == MERGED)
                .collect();
            pulls.sort_by_key(|pull| !into(pull));
            Some((
                name.strip_prefix('c')?.to_owned(),
                pulls.into_iter().next()?,
            ))
        })
        .collect();
    let ids: Vec<&str> = found.iter().map(|(_, pull)| pull.id.as_str()).collect();
    let trusted = gh.trusted(root, &ids)?;
    Ok(found
        .into_iter()
        .map(|(commit, pull)| {
            let title = trusted.text(&pull.id).then(|| one_line(&pull.title));
            let merged_by = MergedBy {
                number: pull.number,
                url: pull.url,
                title,
            };
            (commit, merged_by)
        })
        .collect())
}

fn short(commit: &str) -> &str {
    commit.get(..SHORT_COMMIT).unwrap_or(commit)
}

fn files(count: usize) -> String {
    match count {
        1 => String::from("1 file"),
        many => format!("{many} files"),
    }
}

fn gone_in_words(gone: &GoneName) -> String {
    let (by, uses) = match gone.taken_out_by {
        Side::Base => ("the base", "this branch"),
        Side::Branch => ("this branch", "the base"),
    };
    format!(
        "{uses} newly uses `{}`, which {by} took out of {}",
        gone.name,
        one_line(&gone.was_in)
    )
}

fn look_at_in_words(look_at: &LookAt) -> String {
    let both = look_at
        .changed_on_both_sides
        .then(|| String::from("both sides changed it"));
    let why: Vec<String> = both
        .into_iter()
        .chain(look_at.names_gone.iter().map(gone_in_words))
        .collect();
    format!("- {}: {}", one_line(&look_at.file), why.join("; "))
}

impl BaseTold {
    pub fn of(gh: &Gh, root: &Path, merge: BaseBroughtIn, mut notes: Vec<String>) -> BaseTold {
        let pull_requests = pull_requests_of(gh, root, &merge).unwrap_or_else(|error| {
            notes.push(format!(
                "the pull requests of the base's commits could not be read: {}",
                one_line(&format!("{error:#}"))
            ));
            BTreeMap::new()
        });
        BaseTold {
            merge,
            pull_requests,
            notes,
        }
    }

    fn commit_lines(&self, commit: &BaseCommit) -> Vec<String> {
        let merged_by = self.pull_requests.get(&commit.commit).map(|by| {
            let title = by.title.as_ref().map(|title| format!(" \"{title}\""));
            format!(
                " (pull request #{}{} {})",
                by.number,
                title.unwrap_or_default(),
                by.url
            )
        });
        let subject = one_line(&commit.subject);
        let mut lines = vec![format!(
            "  - {} {subject}{}",
            commit.commit,
            merged_by.unwrap_or_default()
        )];
        let body = commit.body.lines().filter(|line| !line.trim().is_empty());
        lines.extend(body.map(|line| format!("      {}", one_line(line))));
        lines
    }

    fn left_lines(&self, left: &LeftFile) -> Vec<String> {
        let how = if left.has_markers {
            ""
        } else {
            " (git put no markers in it: git add it to keep it as it stands, or git rm it)"
        };
        let mut lines = vec![format!("- {}{how}", one_line(&left.file))];
        match &left.base_commits {
            None => lines.push(String::from(
                "  No commit of the base changed it by this name.",
            )),
            Some(commits) => {
                lines.push(String::from(
                    "  The base's commits that changed it since the two parted, newest first:",
                ));
                lines.extend(commits.newest.iter().flat_map(|one| self.commit_lines(one)));
                if commits.left_out > 0 {
                    lines.push(format!("  - older ones left out: {}", commits.left_out));
                }
            }
        }
        lines
    }

    fn heading(&self) -> String {
        let BaseBroughtIn {
            branch,
            base,
            base_commit,
            ..
        } = &self.merge;
        let base = format!("{base} ({})", short(base_commit));
        match &self.merge.now {
            BroughtIn::AlreadyThere => format!("{branch} already holds {base}: nothing was done."),
            BroughtIn::Merged { commit } => format!(
                "Merged {base} into {branch}, which is now at {}. Nothing was pushed.",
                short(commit)
            ),
            BroughtIn::Left { files: left, .. } if left.is_empty() => format!(
                "Merging {base} into {branch} is not finished: no conflict is left, but a file the factory writes could not be written. Mend why, then call this again to finish."
            ),
            BroughtIn::Left { files: left, .. } => format!(
                "Merging {base} into {branch} waits for you to settle {}. Edit until no conflict marker is left, then call this again to finish, or with undo to drop the merge.",
                files(left.len())
            ),
        }
    }

    pub fn human(&self) -> String {
        let mut lines = vec![self.heading()];
        if let BroughtIn::Left {
            files,
            written_at_the_end,
            why_not_settled,
        } = &self.merge.now
        {
            lines.extend(files.iter().flat_map(|left| self.left_lines(left)));
            if !written_at_the_end.is_empty() {
                lines.push(format!(
                    "Leave these alone, since the factory writes them when you finish: {}",
                    written_at_the_end.join(", ")
                ));
            }
            let failed = why_not_settled.iter();
            lines
                .extend(failed.map(|why| format!("Not settled by the factory: {}", one_line(why))));
        }
        if !self.merge.settled.is_empty() {
            let settled = self.merge.settled.iter();
            let settled: Vec<String> = settled
                .map(|one| format!("{} (by {})", one_line(&one.file), one_line(&one.by)))
                .collect();
            lines.push(format!("Settled by the factory: {}", settled.join(", ")));
        }
        if !self.merge.look_at.is_empty() {
            lines.push(String::from(
                "Look at these too, since git reported nothing about them and they can still be wrong:",
            ));
            lines.extend(self.merge.look_at.iter().map(look_at_in_words));
        }
        lines.extend(self.notes.iter().map(|note| format!("Note: {note}.")));
        lines.join("\n")
    }
}

pub fn undone_in_words(undone: &BaseUndone) -> String {
    format!(
        "Undid the merge of {}: {} is at {} again.",
        undone.base,
        undone.branch,
        short(&undone.commit)
    )
}
