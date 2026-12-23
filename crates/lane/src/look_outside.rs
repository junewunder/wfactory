use std::path::Path;

use serde::Deserialize;

use crate::git::Git;
use crate::pull_request::{LISTED_FOR_A_BRANCH, is_ancestor};
use crate::{Error, Gh, Repo, issue_of_key};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FoundOutside {
    Landed { commit: String, by: Option<String> },
    IssueClosed { key: String },
    PullRequest { url: String },
    Branch { commit: String },
    Nothing,
}

pub struct LookOutside<'a> {
    git: Git<'static>,
    gh: &'a Gh,
    repo: &'a Repo,
    upstream: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedInAnyState {
    url: String,
    state: String,
    is_cross_repository: bool,
    base_ref_name: String,
    #[serde(default)]
    merge_commit: Option<crate::pull_request::Oid>,
}

#[derive(Deserialize)]
struct IssueStands {
    state: String,
}

impl<'a> LookOutside<'a> {
    pub fn new(gh: &'a Gh, repo: &'a Repo) -> Result<LookOutside<'a>, Error> {
        let git = Git::limited_to(crate::DEFAULT_GIT_LIMIT);
        git.run(&repo.root, &["fetch", "-q", &repo.remote])?;
        Ok(LookOutside {
            git,
            gh,
            upstream: format!("refs/remotes/{}/{}", repo.remote, repo.branch),
            repo,
        })
    }

    fn dir(&self) -> &Path {
        &self.repo.root
    }

    fn commit_at(&self, name: &str) -> Result<Option<String>, Error> {
        let named = format!("{name}^{{commit}}");
        let ran = self
            .git
            .ran(self.dir(), &["rev-parse", "--verify", "--quiet", &named])?;
        Ok((ran.code == Some(0)).then(|| ran.stdout.trim().to_owned()))
    }

    fn is_on_the_branch(&self, commit: &str) -> Result<bool, Error> {
        Ok(self.commit_at(commit)?.is_some()
            && is_ancestor(&self.git, self.dir(), commit, &self.upstream)?)
    }

    fn read<T: serde::de::DeserializeOwned>(&self, args: &[&str]) -> Result<T, Error> {
        let answer = self.gh.run(self.dir(), args)?;
        serde_json::from_str(&answer).map_err(|error| Error::GhAnswer {
            asked: args.join(" "),
            answer: answer.clone(),
            why: error.to_string(),
        })
    }

    fn pull_requests(&self, branch: &str) -> Result<Vec<ListedInAnyState>, Error> {
        let listed: Vec<ListedInAnyState> = self.read(&[
            "pr",
            "list",
            "--head",
            branch,
            "--state",
            "all",
            "--limit",
            LISTED_FOR_A_BRANCH,
            "--json",
            "url,state,isCrossRepository,baseRefName,mergeCommit",
        ])?;
        Ok(listed
            .into_iter()
            .filter(|pull| !pull.is_cross_repository)
            .collect())
    }

    fn closed_issue(&self, key: Option<&str>) -> Result<Option<String>, Error> {
        let Some((key, at)) = key.and_then(|key| Some((key, issue_of_key(key)?))) else {
            return Ok(None);
        };
        let number = at.number.to_string();
        let issue: IssueStands = self.read(&[
            "issue", "view", &number, "--repo", &at.repo, "--json", "state",
        ])?;
        Ok((!issue.state.eq_ignore_ascii_case("open")).then(|| key.to_owned()))
    }

    pub fn find(&self, stands: &tracker::CarriedUnit) -> Result<FoundOutside, Error> {
        for commit in &stands.may_have_landed_as {
            if self.is_on_the_branch(commit)? {
                return Ok(FoundOutside::Landed {
                    commit: commit.clone(),
                    by: None,
                });
            }
        }
        let mut open = None;
        if stands.asked_github {
            for pull in self.pull_requests(&stands.branch)? {
                if pull.state == "MERGED" && pull.base_ref_name == self.repo.branch {
                    let commit = pull.merge_commit.ok_or_else(|| Error::GhAnswer {
                        asked: format!("pr list --head {}", stands.branch),
                        answer: pull.url.clone(),
                        why: String::from("it is merged and names no merge commit yet"),
                    })?;
                    return Ok(FoundOutside::Landed {
                        commit: commit.oid,
                        by: Some(pull.url),
                    });
                }
                if pull.state == "OPEN" {
                    open = Some(pull.url);
                }
            }
            if let Some(key) = self.closed_issue(stands.unit.key.as_deref())? {
                return Ok(FoundOutside::IssueClosed { key });
            }
        }
        if let Some(url) = open {
            return Ok(FoundOutside::PullRequest { url });
        }
        Ok(self
            .tip(&stands.branch)?
            .map_or(FoundOutside::Nothing, |commit| FoundOutside::Branch {
                commit,
            }))
    }

    fn remote_tip(&self, branch: &str) -> Result<Option<String>, Error> {
        self.commit_at(&format!("refs/remotes/{}/{branch}", self.repo.remote))
    }

    fn tip(&self, branch: &str) -> Result<Option<String>, Error> {
        match self.commit_at(&format!("refs/heads/{branch}"))? {
            Some(tip) => Ok(Some(tip)),
            None => self.remote_tip(branch),
        }
    }

    pub fn keep_a_branch_to_resume_from(&self, branch: &str) -> Result<(), Error> {
        let here = self.commit_at(&format!("refs/heads/{branch}"))?;
        if here.is_none()
            && let Some(tip) = self.remote_tip(branch)?
        {
            self.git
                .run(self.dir(), &["branch", "--no-track", branch, &tip])?;
        }
        Ok(())
    }
}
