use std::path::Path;

use jiff::Timestamp;
use serde::Deserialize;
use tracker::ItsLanding;

use crate::fork::Head;
use crate::git::Git;
use crate::pull_request::{LISTED_FOR_A_BRANCH, is_ancestor};
use crate::{Error, Gh, Repo, issue_of_key};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FoundOutside {
    Landed { commit: String, by: Option<String> },
    IssueClosed { key: String },
    PullRequest { url: String },
    PullRequestClosed { url: String },
    Branch { commit: String },
    Nothing,
}

#[derive(Debug)]
pub enum LookedForLanding {
    Found(ItsLanding),
    NotFound,
    NotOnTheBranchAndGitHubCannotTell(Error),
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
    number: u64,
    url: String,
    state: String,
    #[serde(flatten)]
    head: Head,
    base_ref_name: String,
    created_at: Timestamp,
    #[serde(default)]
    closed_at: Option<Timestamp>,
    #[serde(default)]
    merge_commit: Option<crate::pull_request::Oid>,
}

impl ListedInAnyState {
    fn is_of(&self, stands: &tracker::CarriedUnit) -> bool {
        stands.pull_requests.contains(&self.number)
            || stands
                .first_claimed_at
                .is_some_and(|claimed| self.created_at.as_second() >= claimed.as_second())
    }

    fn closed_since_the_owner_sent_back(&self, stands: &tracker::CarriedUnit) -> bool {
        self.state == "CLOSED"
            && match (self.closed_at, stands.owner_sent_back_at) {
                (Some(closed), Some(sent_back)) => closed > sent_back,
                _ => true,
            }
    }
}

#[derive(Deserialize)]
struct IssueStands {
    state: String,
}

impl<'a> LookOutside<'a> {
    pub fn new(gh: &'a Gh, repo: &'a Repo) -> Result<LookOutside<'a>, Error> {
        let git = Git::limited_to(crate::DEFAULT_GIT_LIMIT);
        git.run(&repo.root, &["fetch", "-q", &repo.remote])?;
        if let Some(fork) = &repo.fork {
            git.run(&repo.root, &["fetch", "-q", fork])?;
        }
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
        let heads = self.repo.unit_heads()?;
        let fields = heads.fields(
            "number,url,state,isCrossRepository,baseRefName,createdAt,closedAt,mergeCommit",
        );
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
            &fields,
        ])?;
        Ok(listed
            .into_iter()
            .filter(|pull| heads.hold(&pull.head))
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

    fn merged(
        &self,
        stands: &tracker::CarriedUnit,
        pull: &ListedInAnyState,
    ) -> Result<Option<String>, Error> {
        if !pull.is_of(stands) || pull.state != "MERGED" || pull.base_ref_name != self.repo.branch {
            return Ok(None);
        }
        match &pull.merge_commit {
            Some(commit) => Ok(Some(commit.oid.clone())),
            None => Err(Error::GhAnswer {
                asked: format!("pr list --head {}", stands.branch),
                answer: pull.url.clone(),
                why: String::from("it is merged and names no merge commit yet"),
            }),
        }
    }

    fn adds_nothing(&self, tried: &ItsLanding) -> Result<bool, Error> {
        match &tried.onto {
            Some(onto) if self.commit_at(onto)?.is_some() => {
                Ok(is_ancestor(&self.git, self.dir(), &tried.commit, onto)?)
            }
            _ => Ok(false),
        }
    }

    pub fn landed(
        &self,
        stands: &tracker::CarriedUnit,
        tries: &[ItsLanding],
    ) -> Result<LookedForLanding, Error> {
        for tried in tries {
            if self.is_on_the_branch(&tried.commit)? && !self.adds_nothing(tried)? {
                return Ok(LookedForLanding::Found(tried.clone()));
            }
        }
        Ok(match self.landed_by_pull_request(stands) {
            Ok(Some(landing)) => LookedForLanding::Found(landing),
            Ok(None) => LookedForLanding::NotFound,
            Err(error) => LookedForLanding::NotOnTheBranchAndGitHubCannotTell(error),
        })
    }

    fn landed_by_pull_request(
        &self,
        stands: &tracker::CarriedUnit,
    ) -> Result<Option<ItsLanding>, Error> {
        for pull in self.pull_requests(&stands.branch)? {
            if let Some(commit) = self.merged(stands, &pull)? {
                return Ok(Some(ItsLanding {
                    commit,
                    onto: None,
                    pull_request: Some(pull.number),
                }));
            }
        }
        Ok(None)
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
        let mut closed = None;
        if stands.asked_github {
            for pull in self.pull_requests(&stands.branch)? {
                if let Some(commit) = self.merged(stands, &pull)? {
                    return Ok(FoundOutside::Landed {
                        commit,
                        by: Some(pull.url),
                    });
                }
                if pull.state == "OPEN" {
                    open = Some(pull.url);
                } else if pull.is_of(stands) && pull.closed_since_the_owner_sent_back(stands) {
                    closed = Some(pull.url);
                }
            }
            if let Some(key) = self.closed_issue(stands.unit.key.as_deref())? {
                return Ok(FoundOutside::IssueClosed { key });
            }
        }
        if let Some(url) = open {
            return Ok(FoundOutside::PullRequest { url });
        }
        if let Some(url) = closed {
            return Ok(FoundOutside::PullRequestClosed { url });
        }
        Ok(self
            .tip(&stands.branch)?
            .map_or(FoundOutside::Nothing, |commit| FoundOutside::Branch {
                commit,
            }))
    }

    fn remote_tip(&self, branch: &str) -> Result<Option<String>, Error> {
        self.commit_at(&format!("refs/remotes/{}/{branch}", self.repo.pushes_to()))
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
