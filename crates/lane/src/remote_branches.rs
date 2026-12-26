use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use store::Store;
use tracker::{BRANCH_PREFIX, PULL_REQUEST_STEP, UnitId};

use crate::fork::Head;
use crate::git::{Git, Ran};
use crate::issues::IssueRef;
use crate::pull_request::{PULL_REQUEST_PUSH_STEP, is_ancestor};
use crate::{Error, Gh, Issues, Repo, TakeFailed, issue_of_key};

const HEADS: &str = "refs/heads/";
const DELETED_IN_ONE_PUSH: usize = 50;
const OPEN_PULL_REQUESTS_READ: usize = 10_000;

#[derive(Debug, Clone, Copy)]
pub struct RemoteBranches<'a> {
    pub gh: &'a Gh,
    pub repo: &'a Repo,
    pub git_limit: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    pub branch: String,
    pub unit: UnitId,
    pub title: String,
    pub commit: String,
    pub kept: Option<BranchKept>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchKept {
    NoLandedCommit,
    LandedCommitNotOnBase { landed: String, base: String },
    NoPushOnRecord,
    PushedToSince { last_pushed: String },
    BaseOfPullRequest(u64),
    HeadOfPullRequest(u64),
    IssueNotClosed { repo: String, number: u64 },
    PushRefused { why: String },
}

impl Display for BranchKept {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            BranchKept::NoLandedCommit => write!(f, "its unit is done without a landed commit"),
            BranchKept::LandedCommitNotOnBase { landed, base } => {
                write!(f, "{base} does not hold {landed}, which its unit landed as")
            }
            BranchKept::NoPushOnRecord => write!(f, "wf has no record of a push to it"),
            BranchKept::PushedToSince { last_pushed } => write!(
                f,
                "someone else pushed to it: the last commit wf pushed there is {last_pushed}"
            ),
            BranchKept::BaseOfPullRequest(number) => {
                write!(f, "the open pull request #{number} uses it as its base")
            }
            BranchKept::HeadOfPullRequest(number) => {
                write!(f, "the pull request #{number} from it is still open")
            }
            BranchKept::IssueNotClosed { repo, number } => write!(
                f,
                "GitHub does not say that its issue {repo}#{number} is closed, and until then the branch is the claim on it"
            ),
            BranchKept::PushRefused { why } => write!(f, "the remote did not delete it: {why}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Leftovers {
    pub of_done_units: Vec<Leftover>,
    pub others: usize,
}

#[derive(Debug, Default)]
pub struct DeletedBranches {
    pub deleted: Vec<Leftover>,
    pub kept: Vec<Leftover>,
    pub failed: Option<Error>,
}

struct Owner {
    unit: UnitId,
    title: String,
    key: Option<String>,
    done: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenPullRequest {
    number: u64,
    head_ref_name: String,
    base_ref_name: String,
    #[serde(flatten)]
    head: Head,
}

impl RemoteBranches<'_> {
    pub fn leftovers(&self, store: &Store) -> Result<Leftovers, TakeFailed> {
        let (mut leftovers, issues) = self.judged_without_github(store)?;
        if leftovers
            .of_done_units
            .iter()
            .any(|leftover| leftover.kept.is_none())
        {
            self.keep_those_of_open_pull_requests(&mut leftovers.of_done_units)?;
            self.keep_those_of_open_issues(&mut leftovers.of_done_units, &issues)?;
        }
        Ok(leftovers)
    }

    fn judged_without_github(
        &self,
        store: &Store,
    ) -> Result<(Leftovers, BTreeMap<UnitId, IssueRef>), Error> {
        let conn = store.sql()?;
        let git = Git::limited_to(self.git_limit);
        let root = &self.repo.root;
        let owners = finished_owners(conn)?;
        let listed = git.run(
            root,
            &[
                "ls-remote",
                self.repo.pushes_to(),
                &format!("{HEADS}{BRANCH_PREFIX}*"),
            ],
        )?;
        let mut leftovers = Leftovers::default();
        let mut issues = BTreeMap::new();
        let mut base = None;
        for (commit, name) in listed.lines().filter_map(|line| line.split_once('\t')) {
            let Some(branch) = name.strip_prefix(HEADS) else {
                continue;
            };
            let Some(owner) = owners.get(branch).filter(|_| branch != self.repo.branch) else {
                leftovers.others += 1;
                continue;
            };
            let kept = match self.kept_by_its_unit(conn, owner.unit, commit)? {
                Ok(landed) => {
                    let base = match &base {
                        Some(base) => base,
                        None => base.insert(self.fetched_base(&git)?),
                    };
                    (!holds(&git, self.repo, base, &landed)?).then(|| {
                        BranchKept::LandedCommitNotOnBase {
                            landed,
                            base: format!("{}/{}", self.repo.remote, self.repo.branch),
                        }
                    })
                }
                Err(kept) => Some(kept),
            };
            if let Some(issue) = issue_of(conn, owner)? {
                issues.insert(owner.unit, issue);
            }
            leftovers.of_done_units.push(Leftover {
                branch: branch.to_owned(),
                unit: owner.unit,
                title: owner.title.clone(),
                commit: commit.to_owned(),
                kept,
            });
        }
        Ok((leftovers, issues))
    }

    fn kept_by_its_unit(
        &self,
        conn: &Connection,
        unit: UnitId,
        tip: &str,
    ) -> Result<Result<String, BranchKept>, Error> {
        let claim = tracker::fence_of(conn, unit)?.map(|fence| fence.claim);
        let Some(last_pushed) = last_pushed(conn, unit)?.or_else(|| claim.clone()) else {
            return Ok(Err(BranchKept::NoPushOnRecord));
        };
        if tip != last_pushed && Some(tip) != claim.as_deref() {
            return Ok(Err(BranchKept::PushedToSince { last_pushed }));
        }
        Ok(tracker::landed_commit(conn, unit)?.ok_or(BranchKept::NoLandedCommit))
    }

    fn fetched_base(&self, git: &Git<'_>) -> Result<String, Error> {
        let Repo {
            root,
            remote,
            branch,
            ..
        } = self.repo;
        let tracking = format!("refs/remotes/{remote}/{branch}");
        let refspec = format!("+{HEADS}{branch}:{tracking}");
        git.run(root, &["fetch", "-q", remote, &refspec])?;
        Ok(git.run(root, &["rev-parse", "--verify", &tracking])?)
    }

    fn keep_those_of_open_pull_requests(&self, leftovers: &mut [Leftover]) -> Result<(), Error> {
        let heads = self.repo.unit_heads()?;
        let fields = heads.fields("number,headRefName,baseRefName,isCrossRepository");
        let limit = OPEN_PULL_REQUESTS_READ.to_string();
        let args = [
            "pr", "list", "--state", "open", "--limit", &limit, "--json", &fields,
        ];
        let listed = self.gh.impatient().run(&self.repo.root, &args)?;
        let not_read = |why: String| Error::GhAnswer {
            asked: args.join(" "),
            answer: String::new(),
            why,
        };
        let open: Vec<OpenPullRequest> =
            serde_json::from_str(&listed).map_err(|error| not_read(error.to_string()))?;
        if open.len() >= OPEN_PULL_REQUESTS_READ {
            return Err(not_read(format!(
                "{limit} or more pull requests are open, so not every one was read and no branch is deleted"
            )));
        }
        for leftover in leftovers
            .iter_mut()
            .filter(|leftover| leftover.kept.is_none())
        {
            leftover.kept = open.iter().find_map(|pull_request| {
                if pull_request.base_ref_name == leftover.branch {
                    Some(BranchKept::BaseOfPullRequest(pull_request.number))
                } else if pull_request.head_ref_name == leftover.branch
                    && heads.hold(&pull_request.head)
                {
                    Some(BranchKept::HeadOfPullRequest(pull_request.number))
                } else {
                    None
                }
            });
        }
        Ok(())
    }

    fn keep_those_of_open_issues(
        &self,
        leftovers: &mut [Leftover],
        issues: &BTreeMap<UnitId, IssueRef>,
    ) -> Result<(), TakeFailed> {
        let mut asked: BTreeMap<&str, BTreeSet<u64>> = BTreeMap::new();
        for leftover in leftovers.iter().filter(|leftover| leftover.kept.is_none()) {
            if let Some(issue) = issues.get(&leftover.unit) {
                asked.entry(&issue.repo).or_default().insert(issue.number);
            }
        }
        let mut closed: BTreeSet<(&str, u64)> = BTreeSet::new();
        for (repo, numbers) in asked {
            let numbers: Vec<u64> = numbers.into_iter().collect();
            let found = Issues::new(self.gh, &self.repo.root, repo).closed_among(&numbers)?;
            closed.extend(found.iter().map(|found| (repo, found.number)));
        }
        for leftover in leftovers
            .iter_mut()
            .filter(|leftover| leftover.kept.is_none())
        {
            leftover.kept = issues
                .get(&leftover.unit)
                .filter(|issue| !closed.contains(&(issue.repo.as_str(), issue.number)))
                .map(|issue| BranchKept::IssueNotClosed {
                    repo: issue.repo.clone(),
                    number: issue.number,
                });
        }
        Ok(())
    }

    pub fn delete(&self, leftovers: Vec<Leftover>) -> DeletedBranches {
        let (kept, mut to_delete): (Vec<_>, Vec<_>) = leftovers
            .into_iter()
            .partition(|leftover| leftover.kept.is_some());
        let mut ended = DeletedBranches {
            kept,
            ..DeletedBranches::default()
        };
        while !to_delete.is_empty() && ended.failed.is_none() {
            let rest = to_delete.split_off(to_delete.len().min(DELETED_IN_ONE_PUSH));
            self.delete_in_one_push(std::mem::replace(&mut to_delete, rest), &mut ended);
        }
        if let Some(failed) = &ended.failed {
            let why = failed.to_string();
            ended.kept.extend(to_delete.into_iter().map(|leftover| {
                let why = why.clone();
                Leftover {
                    kept: Some(BranchKept::PushRefused { why }),
                    ..leftover
                }
            }));
        }
        for kept in &ended.kept {
            if let Some(why @ (BranchKept::PushedToSince { .. } | BranchKept::PushRefused { .. })) =
                &kept.kept
            {
                tracing::info!(
                    name: "remote_branch.kept",
                    unit = kept.unit.0,
                    branch = kept.branch,
                    commit = kept.commit,
                    why = %why,
                    "remote_branch.kept"
                );
            }
        }
        ended
    }

    fn delete_in_one_push(&self, leftovers: Vec<Leftover>, ended: &mut DeletedBranches) {
        let git = Git::limited_to(self.git_limit);
        let only_at = leftovers.iter().map(|leftover| {
            format!(
                "--force-with-lease={HEADS}{}:{}",
                leftover.branch, leftover.commit
            )
        });
        let deletions = leftovers
            .iter()
            .map(|leftover| format!(":{HEADS}{}", leftover.branch));
        let args: Vec<String> = ["push", "--porcelain"]
            .map(String::from)
            .into_iter()
            .chain(only_at)
            .chain([self.repo.pushes_to().to_owned()])
            .chain(deletions)
            .collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let (answers, failed) = match git.ran(&self.repo.root, &args) {
            Ok(ran) => {
                let answers = answers_in(&ran);
                let silent = ran.code != Some(0) && answers.is_empty();
                let failed = silent.then(|| crate::git::failed(&self.repo.root, &args, &ran));
                (answers, failed)
            }
            Err(error) => (BTreeMap::new(), Some(error)),
        };
        let unsaid = failed.as_ref().map_or_else(
            || String::from("git push did not say what became of it"),
            ToString::to_string,
        );
        for leftover in leftovers {
            match answers.get(&leftover.branch) {
                Some(Ok(())) => {
                    tracing::info!(
                        name: "remote_branch.deleted",
                        unit = leftover.unit.0,
                        branch = leftover.branch,
                        commit = leftover.commit,
                        "remote_branch.deleted"
                    );
                    ended.deleted.push(leftover);
                }
                refused => {
                    let why = match refused {
                        Some(Err(why)) => why.clone(),
                        _ => unsaid.clone(),
                    };
                    ended.kept.push(Leftover {
                        kept: Some(BranchKept::PushRefused { why }),
                        ..leftover
                    });
                }
            }
        }
        ended.failed = failed.map(Error::from);
    }
}

fn answers_in(ran: &Ran) -> BTreeMap<String, Result<(), String>> {
    ran.stdout
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let (flag, refs, said) = (fields.next()?, fields.next()?, fields.next()?);
            let (_, deleted) = refs.split_once(':')?;
            let branch = deleted.strip_prefix(HEADS)?.to_owned();
            let answer = match flag {
                "-" => Ok(()),
                _ => Err(said.to_owned()),
            };
            Some((branch, answer))
        })
        .collect()
}

fn holds(git: &Git<'_>, repo: &Repo, base: &str, landed: &str) -> Result<bool, Error> {
    let object = format!("{landed}^{{commit}}");
    let known = git.ran(&repo.root, &["cat-file", "-e", &object])?.code == Some(0);
    Ok(known && is_ancestor(git, &repo.root, landed, base)?)
}

fn finished_owners(conn: &Connection) -> Result<BTreeMap<String, Owner>, Error> {
    let mut statement = conn.prepare(
        "SELECT branch.name, unit.id, unit.title, unit.key, unit.state = 'done',
                EXISTS (SELECT 1 FROM branch AS shared JOIN unit AS other ON other.id = shared.unit
                        WHERE shared.name = branch.name AND other.state NOT IN ('done', 'dropped'))
         FROM branch JOIN unit ON unit.id = branch.unit ORDER BY unit.id",
    )?;
    let rows = statement.query_map([], |row| {
        let owner = Owner {
            unit: UnitId(row.get(1)?),
            title: row.get(2)?,
            key: row.get(3)?,
            done: row.get::<_, bool>(4)? && !row.get::<_, bool>(5)?,
        };
        Ok((row.get::<_, String>(0)?, owner))
    })?;
    let mut newest = rows.collect::<Result<BTreeMap<_, _>, _>>()?;
    newest.retain(|_, owner| owner.done);
    Ok(newest)
}

fn issue_of(conn: &Connection, owner: &Owner) -> Result<Option<IssueRef>, Error> {
    let fenced = tracker::fence_of(conn, owner.unit)?.map(|fence| IssueRef {
        repo: fence.repo,
        number: fence.issue,
    });
    Ok(fenced.or_else(|| issue_of_key(owner.key.as_deref()?)))
}

fn last_pushed(conn: &Connection, unit: UnitId) -> Result<Option<String>, Error> {
    Ok(conn
        .query_row(
            "SELECT json_extract(result, '$.head') FROM effect
             WHERE unit = ?1 AND result IS NOT NULL AND json_extract(result, '$.head') IS NOT NULL
               AND ((kind = ?2 AND json_extract(result, '$.redo') IS NULL)
                    OR (kind = ?3 AND json_extract(result, '$.pushed') = 'to'))
             ORDER BY id DESC LIMIT 1",
            params![unit.0, PULL_REQUEST_STEP, PULL_REQUEST_PUSH_STEP],
            |row| row.get(0),
        )
        .optional()?)
}
