use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use serde::Serialize;
use tracker::{FencePullRequest, branch_from_key};

use crate::claim_part::shown_login;
use crate::fence::{
    CLAIM_BY_TRAILER, CLAIM_TRAILER, ClaimSeen, Closing, DRAFT_TRAILER, FENCE_ROUNDS, NO_DRAFT,
    Ours, Site, age_in_words, held_elsewhere, newest_claim, trailer_of,
};
use crate::fork::repository_on;
use crate::git::Git;
use crate::persons_trees::{NewTree, PersonsTrees, TreeRefused};
use crate::pull_request::{is_ancestor, merging, open_for};
use crate::workspace::{hold_trees, holders};
use crate::{DEFAULT_GIT_LIMIT, Error, Gh, IssueQueue, IssueRef, Issues, Prepare, Repo, ToolError};

const GIT: Git<'static> = Git::limited_to(DEFAULT_GIT_LIMIT);
pub(crate) const STARTED_BY_TRAILER: &str = "Wf-Started-By";
const STARTED_REFS: &str = "refs/wf/started/";
const A_SHELL: &str = "a-shell";
const ACCOUNT_NOT_KNOWN: &str = "unknown";
const TITLE_KEY_PREFIX: &str = "title:";
const LONGEST_NAME_FROM_A_TITLE: usize = 60;

#[derive(Debug, Clone)]
pub struct Starting {
    pub repo: Repo,
    pub prepare: Option<Prepare>,
    pub issue_queues: Vec<IssueQueue>,
    pub opens_drafts: bool,
    pub holder: Option<String>,
}

impl Starting {
    pub fn of(repo: Repo) -> Starting {
        Starting {
            repo,
            prepare: None,
            issue_queues: Vec::new(),
            opens_drafts: true,
            holder: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOn {
    Issue(u64),
    Title(String),
}

pub struct WorkStart<'a> {
    pub starting: &'a Starting,
    pub root: &'a Path,
    pub state_dir: &'a Path,
    pub gh: &'a Gh,
    pub on: StartOn,
    pub in_a_new_tree: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HeldBy {
    Draft { number: u64, url: String },
    BranchAlone,
    BranchOfThisClone,
    Nothing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkStarted {
    pub key: String,
    pub branch: String,
    pub begins_at: String,
    pub base: String,
    pub work_in: PathBuf,
    pub started_before: bool,
    pub held_by: HeldBy,
    pub replaced: Option<String>,
    pub would_be_taken_as: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum StartRefused {
    #[error("this session works on a unit, whose work tree {} has its branch already: change the files here, and wf pushes them", .0.display())]
    InAUnitsTree(PathBuf),
    #[error("give a title with a letter or a digit in it: the branch is named after it")]
    NoTitle,
    #[error(
        "the remote {0} names no GitHub repository, so there is no telling whose issue this is"
    )]
    NoRepository(String),
    #[error("{0} is closed: reopen it on GitHub first, or start another issue")]
    Closed(String),
    #[error("{why}{}", .claimed.as_ref().map_or_else(String::new, |claimed| format!(". {claimed}")))]
    Held {
        why: String,
        claimed: Option<String>,
    },
    #[error("the remote already has a branch {0}, which is not of this title: give another title")]
    BranchTaken(String),
    #[error("the branch {branch} is checked out in {}, where it may hold work: look there first. To start here, switch that work tree to another branch or remove it", tree.display())]
    CheckedOutElsewhere { branch: String, tree: PathBuf },
    #[error(
        "the local branch {0} has commits that no remote has, so it was left as it is and nothing was pushed: push, rename or delete it first"
    )]
    LocalWork(String),
    #[error("{} {why}, so it was left as it is. Ask again for a new work tree beside the main checkout: tree: true in the tool, --tree by hand", root.display())]
    NotClean { root: PathBuf, why: &'static str },
    #[error("{why}\nNothing is left of the start, so it can be tried again")]
    TakenBack { why: Box<StartRefused> },
    #[error(
        "{why}\nThe start could not all be taken back: {left}. The remote may still have the branch {branch}. Ask again from this session to go on with it. For others it may stay taken until that branch is deleted"
    )]
    LeftBehind {
        why: Box<StartRefused>,
        left: Box<StartRefused>,
        branch: String,
    },
    #[error(
        "this repository has no remote, so no issue has a number here: give a title that says what the work is"
    )]
    NoIssuesHere,
    #[error("this clone has no branch {0} with a commit to start from")]
    NoBaseHere(String),
    #[error("{0}")]
    Queue(String),
    #[error(transparent)]
    Tree(Box<TreeRefused>),
    #[error(transparent)]
    Git(#[from] ToolError),
    #[error(transparent)]
    Lane(Box<Error>),
}

impl From<TreeRefused> for StartRefused {
    fn from(refused: TreeRefused) -> StartRefused {
        StartRefused::Tree(Box::new(refused))
    }
}

impl From<Error> for StartRefused {
    fn from(error: Error) -> StartRefused {
        StartRefused::Lane(Box::new(error))
    }
}

struct Subject {
    key: String,
    branch: String,
    issue: Option<IssueRef>,
    title: String,
    would_be_taken_as: Option<String>,
}

impl Subject {
    fn titled(title: &str) -> Result<Subject, StartRefused> {
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if !title.chars().any(char::is_alphanumeric) {
            return Err(StartRefused::NoTitle);
        }
        Ok(Subject {
            key: format!("{TITLE_KEY_PREFIX}{title}"),
            branch: branch_of_title(&title),
            issue: None,
            title,
            would_be_taken_as: None,
        })
    }

    fn body(
        &self,
        login: Option<&str>,
        site: &Site<'_>,
        beside: &[FencePullRequest],
        claim: &str,
    ) -> Result<String, Error> {
        match &self.issue {
            Some(at) => site.draft_body(&at.repo, at.number, claim, login, beside),
            None => Ok(String::from(
                "The work on this has begun, and this draft shows it. Closing it says that nobody goes on with it.",
            )),
        }
    }
}

enum Found {
    Free { lapsed: Option<String> },
    Ours { tip: String, claim: ClaimSeen },
}

enum HeadWas {
    On(String),
    At(String),
}

enum Placed {
    Here { head_was: HeadWas },
    InATree(PathBuf),
}

struct Start<'a> {
    asked: &'a WorkStart<'a>,
    site: Site<'a>,
    subject: Subject,
    beside: Vec<FencePullRequest>,
    login: Option<String>,
}

fn branch_of_title(title: &str) -> String {
    let named = branch_from_key(title);
    let name = named.trim_start_matches(tracker::BRANCH_PREFIX);
    branch_from_key(&name[..name.len().min(LONGEST_NAME_FROM_A_TITLE)])
}

fn is_the_claim_of(claimed: &str, branch: &str) -> bool {
    let named = match claimed.strip_prefix(TITLE_KEY_PREFIX) {
        Some(title) => branch_of_title(title),
        None => branch_from_key(claimed),
    };
    named == branch
}

pub fn a_session_started(dir: &Path, branch: &str, tip: &str) -> Result<bool, Error> {
    let any_claim = format!("--grep={CLAIM_TRAILER}: ");
    let shown = format!(
        "--format=%(trailers:key={CLAIM_TRAILER},valueonly,separator=%x00)%x1f%(trailers:key={STARTED_BY_TRAILER},valueonly,separator=%x00)"
    );
    let args = [
        "log",
        "--topo-order",
        "--fixed-strings",
        &any_claim,
        &shown,
        tip,
    ];
    let claims = GIT.run(dir, &args)?;
    let newest = claims
        .lines()
        .filter_map(|claim| claim.split_once('\u{1f}'))
        .find(|(claimed, _)| is_the_claim_of(claimed, branch));
    Ok(newest.is_some_and(|(_, started_by)| !started_by.is_empty()))
}

pub(crate) fn began_in_a_session(git: &Git<'_>, repo: &Repo, branch: &str) -> Result<bool, Error> {
    let any_claim = format!("--grep={CLAIM_TRAILER}: ");
    let started_by = format!("--format=%(trailers:key={STARTED_BY_TRAILER},valueonly)");
    let base = format!("^refs/remotes/{}/{}", repo.remote, repo.branch);
    let args = [
        "log",
        "-1",
        "--fixed-strings",
        &any_claim,
        &started_by,
        branch,
        &base,
    ];
    let ran = git.ran(&repo.root, &args)?;
    Ok(ran.code == Some(0) && !ran.stdout.trim().is_empty())
}

impl WorkStart<'_> {
    fn repo(&self) -> Result<Repo, StartRefused> {
        if is_within(self.root, self.state_dir) {
            return Err(StartRefused::InAUnitsTree(self.root.to_path_buf()));
        }
        Ok(Repo {
            root: self.root.to_path_buf(),
            ..self.starting.repo.clone()
        })
    }

    pub fn begin(&self) -> Result<WorkStarted, StartRefused> {
        let repo = self.repo()?;
        let subject = match &self.on {
            StartOn::Issue(number) => self.of_an_issue(&repo, *number)?,
            StartOn::Title(title) => Subject::titled(title)?,
        };
        let login = match self.gh.impatient().signed_in_login(self.root) {
            Ok(login) => shown_login(&login),
            Err(error) => {
                tracing::warn!(name: "work.login_unknown", why = %error, "work.login_unknown");
                None
            }
        };
        let mut start = Start {
            asked: self,
            beside: Vec::new(),
            site: Site {
                git: GIT,
                gh: self.gh,
                repo: &repo,
                now: self.gh.clock.now(),
            },
            subject,
            login,
        };
        let began = start.begin();
        start.logged(began)
    }

    pub fn begin_without_a_remote(&self) -> Result<WorkStarted, StartRefused> {
        let repo = self.repo()?;
        let StartOn::Title(title) = &self.on else {
            return Err(StartRefused::NoIssuesHere);
        };
        let start = Start {
            asked: self,
            beside: Vec::new(),
            site: Site {
                git: GIT,
                gh: self.gh,
                repo: &repo,
                now: self.gh.clock.now(),
            },
            subject: Subject::titled(title)?,
            login: None,
        };
        start.logged(start.begin_from_this_clone())
    }

    fn of_an_issue(&self, repo: &Repo, number: u64) -> Result<Subject, StartRefused> {
        let queues = &self.starting.issue_queues;
        let name = match queues.first() {
            Some(queue) => (queue.repository)(self.root).map_err(StartRefused::Queue)?,
            None => repository_on(&GIT, self.root, &repo.remote)
                .map_err(|_| StartRefused::NoRepository(repo.remote.clone()))?,
        };
        let at = IssueRef { repo: name, number };
        let mut issues = Issues::new(self.gh, self.root, &at.repo);
        let here =
            |queue: &IssueQueue| (queue.repository)(self.root).is_ok_and(|repo| repo == at.repo);
        let mut approvals = queues
            .iter()
            .enumerate()
            .filter(|(i, queue)| self.gh.checks_approval_for_text() && (*i == 0 || here(queue)))
            .map(|(_, queue)| (at.clone(), queue.label))
            .peekable();
        let view = loop {
            issues.gh.approval_for = approvals.next();
            match issues.view(number) {
                Err(Error::IssueByOthers { .. }) if approvals.peek().is_some() => continue,
                view => break view,
            }
        };
        let (title, would_be_taken_as) = match view {
            Ok(issue) => {
                let takes = queues.iter().find(|queue| {
                    queue.admits(&issue) && here(queue) && queue.verify(&issues, number).is_ok()
                });
                (issue.title, takes.map(|queue| queue.kind.to_owned()))
            }
            Err(Error::IssueByOthers { .. }) => (format!("Work on {}#{number}", at.repo), None),
            Err(error) => return Err(error.into()),
        };
        Ok(Subject {
            key: at.key(),
            branch: branch_from_key(&at.key()),
            issue: Some(at),
            title,
            would_be_taken_as,
        })
    }
}

impl Start<'_> {
    fn logged(
        &self,
        began: Result<WorkStarted, StartRefused>,
    ) -> Result<WorkStarted, StartRefused> {
        let issue = self.subject.issue.as_ref().map(|_| &self.subject.key);
        let branch = &self.subject.branch;
        match &began {
            Ok(started) => tracing::info!(
                name: "work.started",
                issue,
                branch,
                base = started.base,
                work_in = %started.work_in.display(),
                started_before = started.started_before,
                held_by = ?started.held_by,
                beside = ?self.beside,
                replaced = started.replaced,
                "work.started"
            ),
            Err(why) => tracing::info!(
                name: "work.not_started",
                issue,
                branch,
                why = %why,
                "work.not_started"
            ),
        }
        began
    }

    fn root(&self) -> &Path {
        self.asked.root
    }

    fn starting(&self) -> &Starting {
        self.asked.starting
    }

    fn local(&self) -> String {
        format!("refs/heads/{}", self.subject.branch)
    }

    fn holder(&self) -> &str {
        self.starting().holder.as_deref().unwrap_or(A_SHELL)
    }

    fn begin(&mut self) -> Result<WorkStarted, StartRefused> {
        let mut lapsed = match self.look()? {
            Found::Ours { tip, claim } => return self.go_on(&tip, &claim),
            Found::Free { lapsed } => lapsed,
        };
        let pushes_to_a_fork = self.site.repo.fork.is_some();
        if !pushes_to_a_fork && self.site.gh.may_push(self.root())? == Some(false) {
            return self.begin_only_here();
        }
        let mut refused = String::new();
        for _ in 0..FENCE_ROUNDS {
            let base = self.site.base()?;
            let local_was = self.can_be_placed(lapsed.as_deref())?;
            let claim = self.claim_on(&base, lapsed.as_deref())?;
            self.remember(&claim)?;
            let branch = &self.subject.branch;
            match self
                .site
                .push_claim(&claim, branch, lapsed.as_deref(), &mut refused)
            {
                Ok(true) => {
                    let mut placed = None;
                    return match self.placed_and_shown(&claim, &mut placed) {
                        Ok((work_in, held_by)) => Ok(WorkStarted {
                            work_in,
                            replaced: lapsed,
                            ..self.started(claim, false, held_by)
                        }),
                        Err(why) => {
                            Err(self.taken_back(why, &claim, lapsed.as_deref(), placed, local_was))
                        }
                    };
                }
                Ok(false) => {
                    self.forget(&claim)?;
                    lapsed = match self.look()? {
                        Found::Ours { tip, claim } => return self.go_on(&tip, &claim),
                        Found::Free { lapsed } => lapsed,
                    };
                }
                Err(why) => {
                    return Err(self.taken_back(
                        why.into(),
                        &claim,
                        lapsed.as_deref(),
                        None,
                        local_was,
                    ));
                }
            }
        }
        Err(Error::FenceKeptMoving {
            branch: self.subject.branch.clone(),
            rounds: FENCE_ROUNDS,
            why: refused,
        }
        .into())
    }

    fn started(&self, begins_at: String, started_before: bool, held_by: HeldBy) -> WorkStarted {
        let Subject {
            key,
            branch,
            would_be_taken_as,
            ..
        } = &self.subject;
        let repo = self.site.repo;
        WorkStarted {
            key: key.clone(),
            branch: branch.clone(),
            begins_at,
            base: format!("{}/{}", repo.remote, repo.branch),
            work_in: self.root().to_path_buf(),
            started_before,
            held_by,
            replaced: None,
            would_be_taken_as: would_be_taken_as.clone(),
        }
    }

    fn look(&mut self) -> Result<Found, StartRefused> {
        let Subject {
            key, branch, issue, ..
        } = &self.subject;
        let site = &self.site;
        let closing = match issue {
            Some(at) => {
                let looked = site.look(&at.repo, at.number)?;
                if looked.closed {
                    return Err(StartRefused::Closed(key.clone()));
                }
                self.beside = looked.beside;
                looked.closing
            }
            None => Vec::new(),
        };
        let tip = site.remote_tip_fetched(branch)?;
        let claim = match &tip {
            Some(tip) => newest_claim(&GIT, self.root(), key, tip)?,
            None => None,
        };
        if let (Some(tip), Some(claim)) = (&tip, &claim)
            && self.is_ours(claim)?
        {
            return self.look_at_ours(tip, claim, &closing);
        }
        if tip.is_some() && claim.is_none() && issue.is_none() {
            return Err(StartRefused::BranchTaken(branch.clone()));
        }
        let held = match closing.first() {
            Some(closing) => Some(held_elsewhere(key, closing, site.now)),
            None => site.branch_held_elsewhere(None, key, branch, &Ours::default())?,
        };
        match held {
            Some(why) => Err(StartRefused::Held {
                why,
                claimed: claim.map(|claim| self.who_claimed(&claim)).transpose()?,
            }),
            None => Ok(Found::Free { lapsed: tip }),
        }
    }

    fn look_at_ours(
        &self,
        tip: &str,
        claim: &ClaimSeen,
        closing: &[Closing],
    ) -> Result<Found, StartRefused> {
        let (site, branch) = (&self.site, &self.subject.branch);
        let ours = Found::Ours {
            tip: tip.to_owned(),
            claim: claim.clone(),
        };
        if open_for(site.gh, site.repo, self.root(), branch)?.is_some() {
            return Ok(ours);
        }
        if let Some(theirs) = closing.iter().find(|closing| !closing.is_from(branch)) {
            return Err(StartRefused::Held {
                why: held_elsewhere(&self.subject.key, theirs, site.now),
                claimed: None,
            });
        }
        if site.holds_only_what_was_merged(branch, &claim.commit, tip)? {
            return Ok(Found::Free {
                lapsed: Some(tip.to_owned()),
            });
        }
        Ok(ours)
    }

    fn is_ours(&self, claim: &ClaimSeen) -> Result<bool, Error> {
        let trailer = |name| trailer_of(&GIT, self.root(), &claim.commit, name);
        if trailer(STARTED_BY_TRAILER)?.is_none() {
            return Ok(false);
        }
        let by = trailer(CLAIM_BY_TRAILER)?.unwrap_or_default();
        if by.split_whitespace().next() != Some(self.holder()) {
            return Ok(false);
        }
        Ok(self.starting().holder.is_some()
            || commit_of(self.root(), &remembered(&claim.commit))?.is_some())
    }

    fn who_claimed(&self, claim: &ClaimSeen) -> Result<String, Error> {
        let trailer = |name| trailer_of(&GIT, self.root(), &claim.commit, name);
        let ago = age_in_words(
            self.site
                .now
                .duration_since(claim.at)
                .max(SignedDuration::ZERO),
        );
        let by = trailer(CLAIM_BY_TRAILER)?.unwrap_or_default();
        let session: String = by
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        Ok(match trailer(STARTED_BY_TRAILER)? {
            Some(login) => {
                let login = shown_login(&login).unwrap_or_else(|| ACCOUNT_NOT_KNOWN.to_owned());
                format!("The account {login} started it {ago} ago, in {session}")
            }
            None => format!("A factory's {session} took it {ago} ago"),
        })
    }

    fn claim_on(&self, base: &str, lapsed: Option<&str>) -> Result<String, Error> {
        let Subject { key, issue, .. } = &self.subject;
        let mut message = format!(
            "Start {}\n\nThis empty commit is the claim of the session that works on it: while the branch holds it, no lane and no other session starts the same work.\n\n{CLAIM_TRAILER}: {key}\n{CLAIM_BY_TRAILER}: {} {}\n{STARTED_BY_TRAILER}: {}",
            match issue {
                Some(at) => format!("{}#{}", at.repo, at.number),
                None => self.subject.title.clone(),
            },
            self.holder(),
            uuid::Uuid::now_v7().simple(),
            self.login.as_deref().unwrap_or(ACCOUNT_NOT_KNOWN),
        );
        if !self.starting().opens_drafts {
            message.push_str(&format!("\n{DRAFT_TRAILER}: {NO_DRAFT}"));
        }
        if let (Some(at), Some(tip)) = (issue, lapsed)
            && let Some(kept) = self.site.keep_tip(key, &at.repo, at.number, tip, &[base])?
        {
            message.push('\n');
            message.push_str(&kept);
        }
        self.site.empty_commit(base, &message)
    }

    fn remember(&self, claim: &str) -> Result<(), ToolError> {
        if self.starting().holder.is_none() {
            GIT.run(self.root(), &["update-ref", &remembered(claim), claim])?;
        }
        Ok(())
    }

    fn forget(&self, claim: &str) -> Result<(), ToolError> {
        if self.starting().holder.is_none() {
            GIT.run(self.root(), &["update-ref", "-d", &remembered(claim)])?;
        }
        Ok(())
    }

    fn checked_out_in(&self) -> Result<Option<PathBuf>, StartRefused> {
        Ok(checked_out_in(self.root(), &self.local())?)
    }

    fn has_local_work(&self, local: &str, remote_tip: Option<&str>) -> Result<bool, Error> {
        let remote = self.site.repo.pushes_to();
        let exclude = format!("--exclude={remote}/{}", self.subject.branch);
        let mut args = vec!["rev-list", "-n2", "--parents", local, "--not"];
        args.extend([exclude.as_str(), "--remotes"]);
        args.extend(remote_tip);
        let listed = GIT.run(self.root(), &args)?;
        let mut commits = listed.lines();
        let Some(first) = commits.next() else {
            return Ok(false);
        };
        if commits.next().is_some() {
            return Ok(true);
        }
        let ids = first.split_whitespace().collect::<Vec<_>>();
        let [commit, parent] = ids.as_slice() else {
            return Ok(true);
        };
        let trailer = |name| trailer_of(&GIT, self.root(), commit, name);
        let tree_of = |id: &str| GIT.run(self.root(), &["rev-parse", &format!("{id}^{{tree}}")]);
        Ok(trailer(CLAIM_TRAILER)?.as_ref() != Some(&self.subject.key)
            || trailer(STARTED_BY_TRAILER)?.is_none()
            || tree_of(commit)? != tree_of(parent)?)
    }

    fn can_be_placed(&self, remote_tip: Option<&str>) -> Result<Option<String>, StartRefused> {
        let branch = &self.subject.branch;
        if let Some(tree) = self.checked_out_in()?
            && (self.asked.in_a_new_tree || !is_same(&tree, self.root()))
        {
            return Err(StartRefused::CheckedOutElsewhere {
                branch: branch.clone(),
                tree,
            });
        }
        let local_tip = || commit_of(self.root(), &self.local());
        let local_was = local_tip()?;
        if let Some(tip) = &local_was
            && self.has_local_work(tip, remote_tip)?
            && (remote_tip.is_some()
                || !self
                    .site
                    .merged_heads_from(branch)?
                    .any(|head| head == *tip)
                || local_tip()? != local_was)
        {
            return Err(StartRefused::LocalWork(branch.clone()));
        }
        self.has_a_place()?;
        Ok(local_was)
    }

    fn has_a_place(&self) -> Result<(), StartRefused> {
        if !self.asked.in_a_new_tree {
            return can_leave_its_commit(self.root());
        }
        let main = main_work_tree(self.root())?;
        let tree = self.trees(&main).place_of(&self.subject.branch)?;
        if tree.symlink_metadata().is_ok() {
            return Err(TreeRefused::FolderTaken(tree).into());
        }
        Ok(())
    }

    fn trees<'t>(&'t self, main: &'t Path) -> PersonsTrees<'t> {
        PersonsTrees {
            main,
            state_dir: self.asked.state_dir,
            prepare: self.starting().prepare,
        }
    }

    fn placed_at(
        &self,
        commit: &str,
        placed: &mut Option<Placed>,
    ) -> Result<PathBuf, StartRefused> {
        let (root, branch, local) = (self.root(), &self.subject.branch, self.local());
        if !self.asked.in_a_new_tree {
            *placed = Some(Placed::Here {
                head_was: head_of(root)?,
            });
            let _trees = hold_trees(self.asked.state_dir)?;
            GIT.run(root, &["worktree", "prune"])?;
            GIT.run(root, &["switch", "-q", "--no-track", "-C", branch, commit])?;
            return Ok(root.to_path_buf());
        }
        let is_there = commit_of(root, &local)?.is_some();
        if is_there {
            GIT.run(root, &["update-ref", &local, commit])?;
        }
        let made = self.trees(&main_work_tree(root)?).make(&NewTree {
            branch,
            from: (!is_there).then_some(commit),
            asked_in: root,
        })?;
        *placed = Some(Placed::InATree(made.path.clone()));
        Ok(made.path)
    }

    fn placed_and_shown(
        &self,
        claim: &str,
        placed: &mut Option<Placed>,
    ) -> Result<(PathBuf, HeldBy), StartRefused> {
        self.site.remote_tip_fetched(&self.subject.branch)?;
        let work_in = self.placed_at(claim, placed)?;
        self.pushes_where_it_was_pushed();
        Ok((work_in, self.shown(claim)?))
    }

    fn pushes_where_it_was_pushed(&self) {
        let branch = &self.subject.branch;
        let of_branch = |setting: &str| format!("branch.{branch}.{setting}");
        let settings = [
            (of_branch("remote"), self.site.repo.pushes_to().to_owned()),
            (of_branch("merge"), self.local()),
        ];
        for (name, value) in settings {
            if let Err(error) = GIT.run(self.root(), &["config", &name, &value]) {
                tracing::warn!(name: "work.no_upstream", branch, why = %error, "work.no_upstream");
            }
        }
    }

    fn shown(&self, claim: &str) -> Result<HeldBy, StartRefused> {
        if !self.starting().opens_drafts {
            return Ok(HeldBy::BranchAlone);
        }
        let Subject { branch, title, .. } = &self.subject;
        let site = &self.site;
        let open = || open_for(site.gh, site.repo, self.root(), branch);
        let draft = match open()? {
            Some(draft) => draft,
            None => {
                let body = self
                    .subject
                    .body(self.login.as_deref(), site, &self.beside, claim)?;
                match site.new_draft(branch, title, &body) {
                    Ok(draft) => draft,
                    Err(error) => match open() {
                        Ok(Some(draft)) => draft,
                        _ => return Err(error.into()),
                    },
                }
            }
        };
        Ok(HeldBy::Draft {
            number: draft.number,
            url: draft.url,
        })
    }

    fn go_on(&self, tip: &str, claim: &ClaimSeen) -> Result<WorkStarted, StartRefused> {
        let work_in = match self.checked_out_in()? {
            Some(tree) => tree,
            None => {
                let local = self.local();
                let at = match commit_of(self.root(), &local)? {
                    Some(at) if is_ancestor(&GIT, self.root(), &claim.commit, &at)? => at,
                    Some(_) if self.has_local_work(&local, Some(tip))? => {
                        return Err(StartRefused::LocalWork(self.subject.branch.clone()));
                    }
                    _ => tip.to_owned(),
                };
                self.has_a_place()?;
                let work_in = self.placed_at(&at, &mut None)?;
                self.pushes_where_it_was_pushed();
                work_in
            }
        };
        let held_by = self.shown(&claim.commit)?;
        Ok(WorkStarted {
            work_in,
            ..self.started(tip.to_owned(), true, held_by)
        })
    }

    fn begin_from_this_clone(&self) -> Result<WorkStarted, StartRefused> {
        let from = &self.site.repo.branch;
        let base = commit_of(self.root(), &format!("refs/heads/{from}"))?
            .ok_or_else(|| StartRefused::NoBaseHere(from.clone()))?;
        let local = commit_of(self.root(), &self.local())?;
        let own_work = match &local {
            Some(local) => !is_ancestor(&GIT, self.root(), local, &base)?,
            None => false,
        };
        let checked_out = self.checked_out_in()?;
        let started_before = own_work || checked_out.is_some();
        let (work_in, at) = match (checked_out, local) {
            (Some(tree), Some(local)) => (tree, local),
            (_, local) => {
                let at = local.filter(|_| own_work).unwrap_or(base);
                self.has_a_place()?;
                (self.placed_at(&at, &mut None)?, at)
            }
        };
        Ok(WorkStarted {
            work_in,
            base: from.clone(),
            ..self.started(at, started_before, HeldBy::BranchOfThisClone)
        })
    }

    fn begin_only_here(&self) -> Result<WorkStarted, StartRefused> {
        let local = commit_of(self.root(), &self.local())?;
        let started_before = local.is_some();
        let base = self.site.base()?;
        let at = local.unwrap_or(base);
        let work_in = match self.checked_out_in()? {
            Some(tree) => tree,
            None => {
                self.has_a_place()?;
                self.placed_at(&at, &mut None)?
            }
        };
        Ok(WorkStarted {
            work_in,
            ..self.started(at, started_before, HeldBy::Nothing)
        })
    }

    fn taken_back(
        &self,
        why: StartRefused,
        claim: &str,
        lapsed: Option<&str>,
        placed: Option<Placed>,
        local_was: Option<String>,
    ) -> StartRefused {
        let why = Box::new(why);
        match self.take_back(claim, lapsed, placed, local_was) {
            Ok(()) => StartRefused::TakenBack { why },
            Err(left) => StartRefused::LeftBehind {
                why,
                left: Box::new(left),
                branch: self.subject.branch.clone(),
            },
        }
    }

    fn take_back(
        &self,
        claim: &str,
        lapsed: Option<&str>,
        placed: Option<Placed>,
        local_was: Option<String>,
    ) -> Result<(), StartRefused> {
        let (root, branch, local) = (self.root(), &self.subject.branch, self.local());
        let mut refused = String::new();
        if !self.site.restore_tip(branch, claim, lapsed, &mut refused)?
            && self.site.remote_tip_fetched(branch)?.as_deref() == Some(claim)
        {
            return Err(Error::FenceKeptMoving {
                branch: branch.clone(),
                rounds: 1,
                why: refused,
            }
            .into());
        }
        match placed {
            Some(Placed::InATree(work_in)) => {
                let main = main_work_tree(root)?;
                self.trees(&main).take_back(&work_in, &local, None)?;
            }
            Some(Placed::Here {
                head_was: HeadWas::On(before),
            }) if before != *branch => {
                GIT.run(root, &["switch", "-q", &before])?;
            }
            Some(Placed::Here {
                head_was: HeadWas::At(before),
            }) => {
                GIT.run(root, &["switch", "-q", "--detach", &before])?;
            }
            _ => {}
        }
        match local_was {
            Some(before) if self.checked_out_in()?.is_some() => {
                GIT.run(root, &["reset", "-q", "--keep", &before])?;
            }
            Some(before) => {
                GIT.run(root, &["update-ref", &local, &before])?;
            }
            None if commit_of(root, &local)?.is_some() => {
                GIT.run(root, &["branch", "-q", "-D", branch])?;
            }
            None => {}
        }
        self.forget(claim)?;
        tracing::info!(name: "work.taken_back", branch, claim, "work.taken_back");
        Ok(())
    }
}

fn remembered(claim: &str) -> String {
    format!("{STARTED_REFS}{claim}")
}

pub(crate) fn checked_out_in(dir: &Path, local: &str) -> Result<Option<PathBuf>, ToolError> {
    let listed = GIT.run(dir, &["worktree", "list", "--porcelain"])?;
    let trees = holders(&listed, local);
    Ok(trees
        .into_iter()
        .map(PathBuf::from)
        .find(|tree| tree.exists()))
}

pub(crate) fn can_leave_its_commit(root: &Path) -> Result<(), StartRefused> {
    let not_clean = |why| {
        Err(StartRefused::NotClean {
            root: root.to_path_buf(),
            why,
        })
    };
    if !GIT.is_clean(root)? {
        return not_clean("has uncommitted changes");
    }
    if GIT.rebasing(root)? || merging(&GIT, root)? {
        return not_clean("is in the middle of a rebase or a merge");
    }
    let on_no_ref = ["HEAD", "--not", "--branches", "--remotes", "--tags"];
    if holds_what_no_other_has(root, &on_no_ref)? {
        return not_clean("is at a commit that no branch holds");
    }
    Ok(())
}

pub(crate) fn commit_of(dir: &Path, rev: &str) -> Result<Option<String>, ToolError> {
    let commit = format!("{rev}^{{commit}}");
    let ran = GIT.ran(dir, &["rev-parse", "--verify", "--quiet", &commit])?;
    Ok((ran.code == Some(0)).then(|| ran.stdout.trim_end().to_owned()))
}

fn holds_what_no_other_has(dir: &Path, revisions: &[&str]) -> Result<bool, ToolError> {
    let args = [&["rev-list", "-n1"], revisions].concat();
    Ok(!GIT.run(dir, &args)?.is_empty())
}

fn head_of(dir: &Path) -> Result<HeadWas, ToolError> {
    let ran = GIT.ran(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    Ok(match ran.code {
        Some(0) => HeadWas::On(ran.stdout.trim_end().to_owned()),
        _ => HeadWas::At(GIT.head(dir)?),
    })
}

pub(crate) fn main_work_tree(dir: &Path) -> Result<PathBuf, ToolError> {
    let listed = GIT.run(dir, &["worktree", "list", "--porcelain"])?;
    let first = listed
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("worktree "));
    Ok(first.map_or_else(|| dir.to_path_buf(), PathBuf::from))
}

fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn is_same(one: &Path, other: &Path) -> bool {
    resolved(one) == resolved(other)
}

pub(crate) fn is_within(path: &Path, folder: &Path) -> bool {
    resolved(path).starts_with(resolved(folder))
}
