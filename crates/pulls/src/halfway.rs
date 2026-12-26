mod here;
mod on_github;

use std::cmp::Reverse;
use std::path::{Path, PathBuf};

use lane::{Gh, age_in_words};
use serde::Serialize;
use wf::{Checkout, SignedDuration, Timestamp, shell_join};

use crate::branch::repository_at;
use crate::halfway::here::{Branch, Here, Tree};
use crate::halfway::on_github::{OfBranch, OfBranches, Own, PullRequestState, of_branches, own};
use crate::judged::{Line, Shown, Turn, Way};
use crate::text::one_line;
use crate::verbs::show::read_and_judged;

pub const STOPPED_AFTER: SignedDuration = SignedDuration::from_hours(14 * 24);
const FILES_SHOWN: usize = 10;
const SHORT_COMMIT: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stands {
    OnlyHere,
    YourTurn,
    WaitsForOthers,
    Finished,
}

impl Stands {
    fn heading(self) -> &'static str {
        match self {
            Stands::OnlyHere => "Only on this machine:",
            Stands::YourTurn => "The next step is yours:",
            Stands::WaitsForOthers => "Waiting for others:",
            Stands::Finished => "Finished, and can be cleaned up:",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Branch { name: String, tree: Option<PathBuf> },
    WorkTree { path: PathBuf },
    PullRequest { number: u64, url: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftOne {
    pub stands: Stands,
    pub kind: Kind,
    pub at: Timestamp,
    pub age: String,
    pub summary: String,
    pub commits_only_here: usize,
    pub files: Vec<String>,
    pub is_stopped: bool,
    pub next: String,
}

impl LeftOne {
    fn human(&self) -> String {
        let what = match &self.kind {
            Kind::Branch { name, tree: None } => format!("the branch {}", one_line(name)),
            Kind::Branch {
                name,
                tree: Some(tree),
            } => format!("the branch {} in {}", one_line(name), tree.display()),
            Kind::WorkTree { path } => format!("the work tree {}", path.display()),
            Kind::PullRequest { number, .. } => format!("#{number}"),
        };
        let url = match &self.kind {
            Kind::PullRequest { url, .. } => format!(" {url}"),
            Kind::Branch { .. } | Kind::WorkTree { .. } => String::new(),
        };
        format!(
            "- {what}, {} old: {}{url}\n  Next: {}",
            self.age, self.summary, self.next
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct OfUnits {
    pub branches: usize,
    pub work_trees: usize,
    pub pull_requests: usize,
}

impl OfUnits {
    fn human(self) -> Option<String> {
        (self != OfUnits::default()).then(|| {
            format!(
                "Left out, since they are of units, which the lanes look after: {}, {} and {}.",
                counted(self.branches, "branch", "branches"),
                counted(self.work_trees, "work tree", "work trees"),
                counted(
                    self.pull_requests,
                    "open pull request",
                    "open pull requests"
                ),
            )
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftHalfway {
    pub left: Vec<LeftOne>,
    pub of_units: OfUnits,
    pub unread: Vec<String>,
}

impl LeftHalfway {
    pub fn human(&self) -> String {
        let mut lines = Vec::new();
        let mut under = None;
        for one in &self.left {
            if under != Some(one.stands) {
                lines.push(String::from(one.stands.heading()));
                under = Some(one.stands);
            }
            lines.push(one.human());
        }
        if self.left.is_empty() {
            lines.push(String::from(match self.unread.is_empty() {
                true => "Nothing stopped halfway here.",
                false => "Nothing that stopped halfway was found here, but not all was read.",
            }));
        }
        lines.extend(self.of_units.human());
        lines.extend(self.unread.iter().map(|what| format!("Unread: {what}")));
        lines.join("\n")
    }
}

fn counted(count: usize, one: &str, many: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        _ => format!("{count} {many}"),
    }
}

fn command(words: &[&str]) -> String {
    let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    shell_join(&words)
}

fn some_of(paths: &[String]) -> String {
    let named: Vec<String> = paths
        .iter()
        .take(FILES_SHOWN)
        .map(|path| one_line(path))
        .collect();
    match paths.len().saturating_sub(FILES_SHOWN) {
        0 => named.join(", "),
        more => format!("{} and {more} more", named.join(", ")),
    }
}

fn not_committed(tree: &Tree) -> String {
    format!(
        "{} not committed: {}",
        counted(tree.changed.len(), "file", "files"),
        some_of(&tree.changed)
    )
}

struct Looking<'a> {
    here: Here<'a>,
    gh: Gh,
    program: &'a str,
    now: Timestamp,
    own: Vec<Own>,
    of_branches: Option<OfBranches>,
}

impl Looking<'_> {
    fn one(&self, stands: Stands, kind: Kind, at: Timestamp, summary: String) -> LeftOne {
        LeftOne {
            stands,
            kind,
            at,
            age: age_in_words(self.now.duration_since(at)),
            summary,
            commits_only_here: 0,
            files: Vec::new(),
            is_stopped: false,
            next: String::new(),
        }
    }

    fn look_into(&self, tree: &Path) -> String {
        command(&["git", "-C", &tree.to_string_lossy(), "status"])
    }

    fn changed_in(&self, tree: &Tree) -> anyhow::Result<LeftOne> {
        let at = match (tree.changed_at, &tree.commit) {
            (Some(at), _) => at,
            (None, Some(commit)) => self.here.committed_at(commit)?,
            (None, None) => self.now,
        };
        let on = match &tree.branch {
            Some(branch) => format!(" on the branch {}", one_line(branch)),
            None => String::from(" on no branch"),
        };
        let kind = Kind::WorkTree {
            path: tree.path.clone(),
        };
        let summary = format!("{}{on}", not_committed(tree));
        Ok(LeftOne {
            files: tree.changed.clone(),
            next: self.look_into(&tree.path),
            ..self.one(Stands::OnlyHere, kind, at, summary)
        })
    }

    fn pull_requests_of(&self, branch: &Branch) -> Vec<&OfBranch> {
        let found = self.of_branches.iter();
        found
            .flat_map(|found| branch.names().filter_map(|name| found.get(name)))
            .flatten()
            .collect()
    }

    fn holds(&self, pull_request: &OfBranch, commit: &str) -> anyhow::Result<bool> {
        Ok(
            pull_request.lists(commit)
                || self.here.is_within(commit, &pull_request.head_ref_oid)?,
        )
    }

    fn branch(&self, branch: &Branch) -> anyhow::Result<Option<LeftOne>> {
        let commit = branch.commit.as_str();
        let of_it = self.pull_requests_of(branch);
        let mut held_by = Vec::new();
        for pull_request in &of_it {
            if self.holds(pull_request, commit)? {
                held_by.push(*pull_request);
            }
        }
        let in_a = |state| held_by.iter().find(|held| held.state == state);
        if !branch.is_base
            && let Some(why) = self.finished(branch, in_a(PullRequestState::Merged).copied())?
        {
            return Ok(self.can_go(branch, why));
        }
        let heads: Vec<&str> = of_it.iter().map(|of| of.head_ref_oid.as_str()).collect();
        let unpushed = match held_by.is_empty() {
            true => self.here.unpushed(commit, &heads)?,
            false => here::Unpushed {
                count: 0,
                last: None,
            },
        };
        if let Some(last) = unpushed.last {
            return Ok(Some(self.not_pushed(branch, unpushed.count, last)));
        }
        let published_as = self.here.published_as(branch)?;
        let mut own = self.own.iter();
        let has_one = in_a(PullRequestState::Open).is_some()
            || own.any(|own| [published_as, &branch.name].contains(&own.head_ref_name.as_str()));
        if branch.is_base || has_one {
            return Ok(None);
        }
        let closed = in_a(PullRequestState::Closed).copied();
        Ok(Some(self.pushed(branch, published_as, closed)))
    }

    fn finished(
        &self,
        branch: &Branch,
        merged: Option<&OfBranch>,
    ) -> anyhow::Result<Option<String>> {
        let base = &self.here.repo.branch;
        if let Some(merged) = merged {
            return Ok(Some(format!("#{} merged it", merged.number)));
        }
        if self.here.is_on_the_base(&branch.commit)? {
            return Ok(Some(format!("it has no commit that {base} lacks")));
        }
        Ok(self
            .here
            .the_base_has_all_it_changes(&branch.commit)?
            .then(|| {
                format!("{base} has all it changes, in other commits, as a squash or rebase leaves")
            }))
    }

    fn can_go(&self, branch: &Branch, why: String) -> Option<LeftOne> {
        let tree = self.here.tree_on(&branch.name);
        if tree.is_some_and(|tree| !tree.changed.is_empty()) {
            return None;
        }
        let main = self.here.main.to_string_lossy();
        let delete = command(&["git", "-C", &main, "branch", "-D", &branch.name]);
        let next = match tree {
            None => command(&["git", "branch", "-D", &branch.name]),
            Some(tree) if tree.is_main => {
                let base = &self.here.repo.branch;
                let leave = command(&["git", "-C", &main, "switch", base]);
                format!("{leave} && {delete}")
            }
            Some(tree) => format!("{} && {delete}", self.remove(tree)),
        };
        let summary = format!("{why}{}", tree.map(ignored_go_too).unwrap_or_default());
        Some(LeftOne {
            next,
            ..self.one(Stands::Finished, kind_of(branch, tree), branch.at, summary)
        })
    }

    fn remove(&self, tree: &Tree) -> String {
        let main = self.here.main.to_string_lossy();
        match tree.is_gone {
            true => command(&["git", "-C", &main, "worktree", "prune"]),
            false => {
                let path = tree.path.to_string_lossy();
                command(&["git", "-C", &main, "worktree", "remove", &path])
            }
        }
    }

    fn not_pushed(&self, branch: &Branch, count: usize, last: Timestamp) -> LeftOne {
        let name = branch.name.as_str();
        let tree = self.here.tree_on(name);
        let changed = tree.filter(|tree| !tree.changed.is_empty());
        let next = if let Some(tree) = changed {
            self.look_into(&tree.path)
        } else if branch.is_base || !self.here.has_a_remote {
            command(&["git", "log", "--oneline", name, "--not", "--remotes"])
        } else {
            let what = match branch.follows_another_name {
                true => format!("{name}:{name}"),
                false => name.to_owned(),
            };
            command(&["git", "push", "-u", &self.here.push_remote(branch), &what])
        };
        let mut summary = commits_nowhere_else(count, last);
        if let Some(tree) = changed {
            summary.push_str(&format!(", and {}", not_committed(tree)));
        }
        LeftOne {
            commits_only_here: count,
            files: changed.map(|tree| tree.changed.clone()).unwrap_or_default(),
            next,
            ..self.one(Stands::OnlyHere, kind_of(branch, tree), last, summary)
        }
    }

    fn pushed(&self, branch: &Branch, name: &str, closed: Option<&OfBranch>) -> LeftOne {
        let (summary, next) = match (closed, &self.of_branches) {
            (Some(closed), _) => (
                format!("#{} from it was closed without merging", closed.number),
                command(&["gh", "pr", "view", &closed.number.to_string(), "--comments"]),
            ),
            (None, Some(_)) => (
                String::from("it is pushed, and no pull request holds it"),
                command(&["gh", "pr", "create", "--head", &self.head(branch, name)]),
            ),
            (None, None) => (
                String::from("it is pushed, and whether a pull request holds it is unread"),
                command(&["gh", "pr", "list", "--state", "all", "--head", name]),
            ),
        };
        let tree = self.here.tree_on(&branch.name);
        LeftOne {
            next,
            ..self.one(Stands::YourTurn, kind_of(branch, tree), branch.at, summary)
        }
    }

    fn head(&self, branch: &Branch, name: &str) -> String {
        let remote = self.here.push_remote(branch);
        if remote == self.here.repo.remote {
            return name.to_owned();
        }
        let url = self.here.url_of(&remote);
        match url.as_deref().and_then(repository_at) {
            Some((owner, _)) => format!("{owner}:{name}"),
            None => name.to_owned(),
        }
    }

    fn on_no_branch(&self, tree: &Tree, commit: &str) -> anyhow::Result<Option<LeftOne>> {
        let kind = Kind::WorkTree {
            path: tree.path.clone(),
        };
        let unpushed = self.here.unpushed(commit, &["--branches", "--tags"])?;
        if let Some(last) = unpushed.last {
            let mut summary = format!(
                "{}, and on no branch",
                commits_nowhere_else(unpushed.count, last)
            );
            let short = &commit[..commit.len().min(SHORT_COMMIT)];
            let mut next = command(&["git", "branch", &format!("kept-{short}"), commit]);
            if !tree.changed.is_empty() {
                summary.push_str(&format!(", and {}", not_committed(tree)));
                next = self.look_into(&tree.path);
            }
            return Ok(Some(LeftOne {
                commits_only_here: unpushed.count,
                files: tree.changed.clone(),
                next,
                ..self.one(Stands::OnlyHere, kind, last, summary)
            }));
        }
        if tree.is_main || !tree.changed.is_empty() {
            return Ok(None);
        }
        let at = self.here.committed_at(commit)?;
        let summary = format!(
            "it is on no branch and holds nothing of its own{}",
            ignored_go_too(tree)
        );
        Ok(Some(LeftOne {
            next: self.remove(tree),
            ..self.one(Stands::Finished, kind, at, summary)
        }))
    }

    fn pull_request(&self, own: &Own) -> LeftOne {
        let at = own.moved_at();
        let idle = self.now.duration_since(at);
        let is_stopped = own.is_draft && idle >= STOPPED_AFTER;
        let number = own.number.to_string();
        let shows = command(&[self.program, crate::NAME, "show", &number]);
        let kind = Kind::PullRequest {
            number: own.number,
            url: own.url.clone(),
        };
        let (stands, says, next) = match read_and_judged(&self.gh, self.here.root, own.number) {
            Ok((_, shown)) => {
                let (stands, says, next) = self.turn(&shown, &number);
                let title = shown.title.map(|title| format!("({title}) "));
                let says = format!("{}{says}", title.unwrap_or_default());
                (stands, says, next.unwrap_or(shows))
            }
            Err(error) => (
                Stands::YourTurn,
                format!("what keeps it from merging is unread: {error:#}"),
                shows,
            ),
        };
        if !is_stopped {
            return LeftOne {
                next,
                ..self.one(stands, kind, at, says)
            };
        }
        let summary = format!(
            "stopped, a draft with no commit for {}: {says}",
            age_in_words(idle)
        );
        LeftOne {
            is_stopped,
            next: command(&["gh", "pr", "checkout", &number]),
            ..self.one(Stands::YourTurn, kind, at, summary)
        }
    }

    fn turn(&self, shown: &Shown, number: &str) -> (Stands, String, Option<String>) {
        let lines = &shown.in_the_way;
        let is_the_authors = |line: &&Line| matches!(line.turn, Turn::Author { .. });
        let authors = || lines.iter().filter(is_the_authors);
        let more = match lines.len() {
            0 | 1 => String::new(),
            many => format!(", and {} more", counted(many - 1, "thing", "things")),
        };
        let first = authors().find(|line| line.way != Way::Draft);
        if let Some(line) = first.or_else(|| authors().next()) {
            let next = self.authors_step(line.way, number);
            return (Stands::YourTurn, format!("{}{more}", line.what), next);
        }
        if let Some(line) = lines.first() {
            let says = format!("{}: {}{more}", line.turn.human(), line.what);
            let next = command(&[self.program, crate::NAME, "wait", number]);
            return (Stands::WaitsForOthers, says, Some(next));
        }
        match shown.not_known.first() {
            None => (
                Stands::YourTurn,
                String::from("nothing keeps it from merging"),
                Some(command(&["gh", "pr", "merge", number])),
            ),
            Some(what) => (
                Stands::YourTurn,
                format!("nothing found that keeps it from merging, but not all is known: {what}"),
                None,
            ),
        }
    }

    fn authors_step(&self, way: Way, number: &str) -> Option<String> {
        Some(match way {
            Way::Draft => command(&["gh", "pr", "ready", number]),
            Way::Conflict => command(&["gh", "pr", "checkout", number]),
            Way::Behind => command(&["gh", "pr", "update-branch", number]),
            Way::Check => command(&["gh", "pr", "checks", number]),
            Way::ChangesAsked | Way::Thread => {
                command(&[self.program, crate::NAME, "remarks", number])
            }
            Way::Review => return None,
        })
    }
}

fn kind_of(branch: &Branch, tree: Option<&Tree>) -> Kind {
    Kind::Branch {
        name: branch.name.clone(),
        tree: tree.map(|tree| tree.path.clone()),
    }
}

fn commits_nowhere_else(count: usize, last: Timestamp) -> String {
    let date = last.strftime("%Y-%m-%d");
    match count {
        1 => format!("1 commit that is on no remote, made {date}"),
        _ => format!("{count} commits that are on no remote, the last made {date}"),
    }
}

fn ignored_go_too(tree: &Tree) -> String {
    if tree.is_main || tree.ignored.is_empty() {
        return String::new();
    }
    format!(
        ". Removing its work tree also deletes what git ignores there: {}",
        some_of(&tree.ignored)
    )
}

pub fn left_by(checkout: &Checkout<'_>, program: &str) -> anyhow::Result<LeftHalfway> {
    let mut here = Here::read(checkout)?;
    let mut unread = std::mem::take(&mut here.unread);
    let mut of_units = OfUnits {
        branches: here.branches_of_units,
        work_trees: here.trees_of_units,
        pull_requests: 0,
    };
    let gh = checkout.gh.impatient();
    let names: Vec<&str> = here
        .branches
        .iter()
        .filter(|branch| !branch.is_base)
        .flat_map(Branch::names)
        .collect();
    let own = own(&gh, checkout.root).map(|own| {
        unread.extend(own.cut);
        own.open
    });
    let of_branches = match &own {
        Ok(_) => of_branches(&gh, checkout.root, &names).map_err(|error| {
            unread.push(format!(
                "what became of the pull requests of each branch, so a merged one may be listed as work: {error:#}"
            ));
        }),
        Err(error) => {
            unread.push(format!(
                "the pull requests, so none is listed, and a branch that one of them merged may be listed as work: {error:#}"
            ));
            Err(())
        }
    };
    let (own, of_branches) = (own.unwrap_or_default(), of_branches.ok());
    let (of_the_units, own): (Vec<Own>, Vec<Own>) = own.into_iter().partition(|own| {
        here.units
            .has_with_claim(&own.head_ref_name, own.first_message())
    });
    of_units.pull_requests = of_the_units.len();
    let looking = Looking {
        now: checkout.gh.clock.now(),
        here,
        gh,
        program,
        own,
        of_branches,
    };
    let mut left = Vec::new();
    for branch in &looking.here.branches {
        left.extend(looking.branch(branch)?);
    }
    for tree in &looking.here.trees {
        if let (None, Some(commit)) = (&tree.branch, &tree.commit) {
            left.extend(looking.on_no_branch(tree, commit)?);
        }
        let is_told = left.iter().any(|one: &LeftOne| {
            !one.files.is_empty()
                && match &one.kind {
                    Kind::Branch { tree: Some(at), .. } | Kind::WorkTree { path: at } => {
                        *at == tree.path
                    }
                    Kind::Branch { tree: None, .. } | Kind::PullRequest { .. } => false,
                }
        });
        if !tree.changed.is_empty() && !is_told {
            left.push(looking.changed_in(tree)?);
        }
    }
    left.extend(looking.own.iter().map(|own| looking.pull_request(own)));
    left.sort_by_key(|one| (one.stands, one.commits_only_here == 0, Reverse(one.at)));
    Ok(LeftHalfway {
        left,
        of_units,
        unread,
    })
}
