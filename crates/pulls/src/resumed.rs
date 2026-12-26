use std::path::Path;

use anyhow::{Context, bail};
use lane::{
    BranchStands, CommitSeen, EarlierBranch, PickedUp, Repo, UnitOfBranch, WhoseCommits,
    age_in_words,
};
use serde::Serialize;
use wf::{Checkout, SignedDuration, Timestamp, ToolAnswer};

use crate::background::{Background, IssueBehind, Pushed, pushes};
use crate::base_since::BaseSince;
use crate::branch::{as_written, branch_checked_out, pull_request_of, repository_at};
use crate::judged::Shown;
use crate::reading::Read;
use crate::rules::Known;
use crate::text::one_line;
use crate::verbs::remarks::{OpenRemarks, remarks};
use crate::verbs::show::read_and_judged;

const SHORT_COMMIT: usize = 9;
const MOST_COMMITS_SHOWN: usize = 10;
const MOST_MERGED_SHOWN: usize = 5;
const ROOM_FOR_THE_DESCRIPTION: usize = 6 * 1024;
const STILL_AT_IT: SignedDuration = SignedDuration::from_hours(24);
const MERGED: &str = "MERGED";
const CLOSED: &str = "CLOSED";
const SOMEONE: &str = "a deleted account";
const INSIST: &str = "To check it out all the same, ask again with anyway: true (--anyway by hand)";

pub struct Resuming {
    pub number: Option<u64>,
    pub branch: Option<String>,
    pub whose_commits: Option<WhoseCommits>,
    pub in_a_new_tree: bool,
    pub anyway: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Resumed {
    pub number: u64,
    pub url: String,
    pub reasons_not_to_go_on: Vec<String>,
    pub picked_up: Option<PickedUp>,
    pub why_not_picked_up: Option<String>,
    pub by: Option<String>,
    pub last_pushed: Option<Pushed>,
    pub issues: Vec<IssueBehind>,
    pub branch: Option<BranchStands>,
    pub unit: Option<UnitOfBranch>,
    pub stands: Shown,
    pub changed_on_the_base: Known<BaseSince>,
    pub open_remarks: Known<OpenRemarks>,
    pub not_known: Vec<String>,
    pub description: Option<String>,
    #[serde(skip)]
    now: Timestamp,
}

fn short(commit: &str) -> &str {
    commit.get(..SHORT_COMMIT).unwrap_or(commit)
}

fn quoted(title: Option<&String>) -> String {
    title.map_or_else(String::new, |title| format!(" \"{title}\""))
}

fn ago(now: Timestamp, at: Timestamp) -> String {
    format!("{} ago, at {at}", age_in_words(now.duration_since(at)))
}

fn cut(text: &str, room: usize) -> String {
    if text.len() <= room {
        return text.to_owned();
    }
    let kept = &text[..text.floor_char_boundary(room)];
    format!(
        "{kept}…\n(cut here, {} bytes more)",
        text.len() - kept.len()
    )
}

fn commits(count: usize) -> String {
    match count {
        1 => String::from("1 commit"),
        many => format!("{many} commits"),
    }
}

fn listed(seen: &[CommitSeen]) -> String {
    let mut shown: Vec<String> = seen
        .iter()
        .take(MOST_COMMITS_SHOWN)
        .map(|one| format!("\n  - {} {}", short(&one.commit), one_line(&one.subject)))
        .collect();
    if let Some(more @ 1..) = seen.len().checked_sub(MOST_COMMITS_SHOWN) {
        shown.push(format!("\n  - and {more} older ones"));
    }
    shown.concat()
}

fn of_the_issues(issues: &[IssueBehind], now: Timestamp) -> Vec<String> {
    let mut reasons = Vec::new();
    for issue in issues.iter().filter(|issue| issue.is_closed) {
        let closed_as = issue.closed_as.as_ref().map(|how| format!(" as {how}"));
        let at = issue.closed_at.map(|at| format!(", {}", ago(now, at)));
        reasons.push(format!(
            "The issue {}{} is closed{}{}. {}",
            issue.name,
            quoted(issue.title.as_ref()),
            closed_as.unwrap_or_default(),
            at.unwrap_or_default(),
            issue.url
        ));
    }
    for issue in issues {
        let merged = issue.merged_too.iter().take(MOST_MERGED_SHOWN);
        reasons.extend(merged.map(|one| {
            let at = one.at.map(|at| format!(", {}", ago(now, at)));
            format!(
                "Pull request #{}{}, which names the issue {} too, was merged{}: look at what it did already. {}",
                one.number,
                quoted(one.title.as_ref()),
                issue.name,
                at.unwrap_or_default(),
                one.url
            )
        }));
        if let Some(more @ 1..) = issue.merged_too.len().checked_sub(MOST_MERGED_SHOWN) {
            reasons.push(format!(
                "{more} older merged pull requests name the issue {} too.",
                issue.name
            ));
        }
    }
    reasons
}

fn of_the_forced_push(stands: &BranchStands, remote: &str, branch: &str) -> Option<String> {
    let forced = stands.pushed_with_force.as_ref()?;
    let only_here = match forced.only_here.len() {
        0 => String::from("No commit is left that only this checkout has."),
        count => format!(
            "Only this checkout still has {}:{}",
            commits(count),
            listed(&forced.only_here)
        ),
    };
    Some(format!(
        "{remote}/{branch} was pushed with force since it was last fetched here, when it was at {}. {only_here}",
        short(&forced.was_at)
    ))
}

fn of_the_branch(stands: &BranchStands, remote: &str, branch: &str) -> Vec<String> {
    let there = format!("{remote}/{branch}");
    let mut reasons = Vec::from_iter(of_the_forced_push(stands, remote, branch));
    if stands.on_the_remote.is_none() {
        reasons.push(format!("The remote {remote} has no branch {branch}."));
    }
    if let Some(local) = stands
        .local
        .as_ref()
        .filter(|local| !local.remote_lacks.is_empty())
    {
        let tree = local.checked_out_in.as_ref();
        let tree = tree.map(|tree| format!(", checked out in {}", tree.display()));
        let mut said = format!(
            "The local branch {branch}, at {}{}, has {} that the remote's lacks:{}",
            short(&local.at),
            tree.unwrap_or_default(),
            commits(local.remote_lacks.len()),
            listed(&local.remote_lacks)
        );
        if let Some(tip) = &stands.on_the_remote {
            said.push_str(&match local.lacks_of_the_remote.len() {
                0 => format!(
                    "\n  {there}, at {}, has none that the local one lacks.",
                    short(tip)
                ),
                count => format!(
                    "\n  {there}, at {}, has {} that the local one lacks:{}",
                    short(tip),
                    commits(count),
                    listed(&local.lacks_of_the_remote)
                ),
            });
        }
        reasons.push(said);
    }
    reasons
}

fn take_instead(
    unit: &UnitOfBranch,
    stands: &BranchStands,
    remote: &str,
    branch: &str,
) -> Option<anyhow::Error> {
    if unit.is_over || !stands.has_here_what_the_remote_lacks() {
        return None;
    }
    Some(anyhow::anyhow!(
        "the branch {branch} belongs to unit {} \"{}\" ({}), and the remote does not have all that this checkout has of it, so it is not picked up here. To go on with it, take the unit: call take with unit {}\n{}",
        unit.id,
        one_line(&unit.title),
        unit.state,
        unit.id,
        of_the_branch(stands, remote, branch).join("\n")
    ))
}

fn pull_request_or_unit_of(
    checkout: &Checkout<'_>,
    database: &Path,
    remote: &str,
    branch: &str,
) -> anyhow::Result<u64> {
    let not_found = match pull_request_of(checkout, branch) {
        Ok(number) => return Ok(number),
        Err(error) => error,
    };
    let named = earlier_branch(checkout, remote, branch);
    if named.works_in_a_units_tree() {
        return Err(not_found);
    }
    let Some(unit) = named.unit(database)?.filter(|unit| !unit.is_over) else {
        return Err(not_found);
    };
    let stands = named.looked_at().with_context(|| {
        format!(
            "{not_found:#}. The branch belongs to unit {}, and it could not be fetched",
            unit.id
        )
    })?;
    if let Some(refused) = take_instead(&unit, &stands, remote, branch) {
        return Err(refused);
    }
    Err(match of_the_forced_push(&stands, remote, branch) {
        Some(forced) => anyhow::anyhow!("{not_found:#}\n{forced}"),
        None => not_found,
    })
}

fn remote_of(repo: &Repo, behind: &Background) -> anyhow::Result<Option<String>> {
    if !behind.is_from_another_repository {
        return Ok(Some(repo.remote.clone()));
    }
    let Some((fork, head)) = repo.fork.as_ref().zip(behind.head_repository.as_ref()) else {
        return Ok(None);
    };
    let url = as_written(&repo.root, fork)?;
    let is_our_fork = url
        .as_deref()
        .and_then(repository_at)
        .is_some_and(|(owner, name)| format!("{owner}/{name}").eq_ignore_ascii_case(head));
    Ok(is_our_fork.then(|| fork.clone()))
}

struct Whose {
    says: Option<String>,
    last_pushed: Option<Pushed>,
    is_still_at_it: bool,
}

impl Whose {
    fn of(checkout: &Checkout<'_>, read: &Read, behind: &Background, now: Timestamp) -> Whose {
        let author = read.facts.author.as_ref().map(|author| &author.login);
        if author.is_some_and(|author| author.eq_ignore_ascii_case(&read.signed_in)) {
            return Whose {
                says: None,
                last_pushed: None,
                is_still_at_it: false,
            };
        }
        let author = author.map_or(SOMEONE, String::as_str);
        let branch = &read.facts.head_ref_name;
        let pushed = behind
            .head_repository
            .as_ref()
            .context("its repository is gone")
            .and_then(|repository| pushes(checkout.gh, checkout.root, repository, branch));
        let (says, at, last_pushed) = match pushed {
            Ok(pushes) if !pushes.is_empty() => {
                let by_others = pushes
                    .into_iter()
                    .find(|one| !one.by.eq_ignore_ascii_case(&read.signed_in));
                match by_others {
                    Some(last) if last.by.eq_ignore_ascii_case(author) => (
                        format!("who last pushed to it {}", ago(now, last.at)),
                        Some(last.at),
                        Some(last),
                    ),
                    Some(last) => (
                        format!("and {} last pushed to it, {}", last.by, ago(now, last.at)),
                        Some(last.at),
                        Some(last),
                    ),
                    None => (
                        String::from("and every push GitHub remembers is by this account"),
                        None,
                        None,
                    ),
                }
            }
            unread => {
                let why = match unread {
                    Ok(_) => String::from("GitHub remembers no push to it"),
                    Err(error) => format!(
                        "when it was last pushed could not be read ({})",
                        one_line(&format!("{error:#}"))
                    ),
                };
                let newest = behind.newest_commit_at;
                let dated =
                    newest.map(|at| format!(". Its newest commit was made {}", ago(now, at)));
                (
                    format!("and {why}{}", dated.unwrap_or_default()),
                    newest,
                    None,
                )
            }
        };
        Whose {
            says: Some(format!("It is the pull request of {author}, {says}.")),
            last_pushed,
            is_still_at_it: at.is_some_and(|at| now.duration_since(at) < STILL_AT_IT),
        }
    }
}

fn earlier_branch<'a>(
    checkout: &Checkout<'a>,
    remote: &'a str,
    branch: &'a str,
) -> EarlierBranch<'a> {
    EarlierBranch {
        starting: checkout.starting,
        root: checkout.root,
        state_dir: checkout.state_dir,
        remote,
        branch,
    }
}

pub fn resumed(checkout: &Checkout<'_>, asked: &Resuming) -> anyhow::Result<Resumed> {
    let (root, state_dir) = (checkout.root, checkout.state_dir);
    let now = checkout.gh.clock.now();
    let repo = Repo {
        root: root.to_path_buf(),
        ..checkout.starting.repo.clone()
    };
    let database = state_dir.join(wf::DATABASE_FILE);
    let number = match asked.number {
        Some(number) => number,
        None => {
            let branch = match &asked.branch {
                Some(branch) => branch.clone(),
                None => branch_checked_out(root)?,
            };
            pull_request_or_unit_of(checkout, &database, repo.pushes_to(), &branch)?
        }
    };
    let (read, stands) = read_and_judged(checkout.gh, root, number)?;
    let facts = &read.facts;
    let gh = checkout.gh.asking_about(crate::NAME, [number]);
    let behind = Background::read(&gh, root, number, &facts.url)?;
    let branch = &facts.head_ref_name;
    let is_merged = facts.state == MERGED;
    let mut not_known = behind.not_known.clone();

    let remote = remote_of(&repo, &behind)?;
    let earlier = remote
        .as_deref()
        .map(|remote| earlier_branch(checkout, remote, branch));
    if earlier
        .as_ref()
        .is_some_and(EarlierBranch::works_in_a_units_tree)
    {
        bail!(
            "this session works on a unit, whose work tree {} has its branch already: change the files here, and wf pushes them",
            root.display()
        );
    }
    let unit = match &earlier {
        Some(earlier) => earlier.unit(&database)?,
        None => None,
    };
    let looked = earlier.as_ref().map(EarlierBranch::looked_at).transpose();
    if let (Some(earlier), Ok(Some(looked)), Some(unit)) = (&earlier, &looked, &unit)
        && let Some(refused) = take_instead(unit, looked, earlier.remote, branch)
    {
        return Err(refused);
    }

    let mut reasons = of_the_issues(&behind.issues, now);
    let mut held = None;
    if is_merged || facts.state == CLOSED {
        let how = match is_merged {
            true => "merged",
            false => "closed without a merge",
        };
        let at = behind.merged_at.map(|at| format!(", {}", ago(now, at)));
        reasons.push(format!("It is {how} already{}.", at.unwrap_or_default()));
    }
    if is_merged {
        held = Some(format!("it is merged. {INSIST}"));
    }
    let whose = Whose::of(checkout, &read, &behind, now);
    reasons.extend(whose.says);
    if whose.is_still_at_it {
        held = Some(format!(
            "someone else pushed to it within the last day and may still work on it: ask them first. {INSIST}"
        ));
    }
    if let Some(unit) = unit.as_ref().filter(|unit| !unit.is_over) {
        reasons.push(format!(
            "Its branch belongs to unit {} \"{}\", which is {}: a lane may change it at any time, and call take with unit {} to go on with it safely.",
            unit.id,
            one_line(&unit.title),
            unit.state,
            unit.id
        ));
        held = Some(format!(
            "a unit works on it: take the unit instead. {INSIST}"
        ));
    }
    let mut picked_up = None;
    let mut why_not = held.filter(|_| !asked.anyway);
    let mut branch_stands = None;
    match (&earlier, looked) {
        (None, _) | (_, Ok(None)) => {
            let fork = behind.head_repository.as_deref();
            let fork = fork.unwrap_or("that was deleted since");
            why_not = Some(format!(
                "it comes from the fork {fork}, and its code is a stranger's, so it is only described"
            ));
        }
        (Some(_), Err(error)) => {
            why_not = Some(format!(
                "its branch could not be fetched, so nothing says whether the local one is up to date: {error}"
            ));
        }
        (Some(earlier), Ok(Some(looked))) => {
            reasons.extend(of_the_branch(&looked, earlier.remote, branch));
            if why_not.is_none() {
                match earlier.picked_up(&looked, asked.whose_commits, asked.in_a_new_tree) {
                    Ok(done) => picked_up = Some(done),
                    Err(error) => why_not = Some(error.to_string()),
                }
            }
            branch_stands = Some(looked);
        }
    }

    let changed_on_the_base = if is_merged {
        Known::NotRead(String::from("it is merged, so its base has it"))
    } else {
        let head = branch_stands
            .as_ref()
            .and_then(|stands| stands.on_the_remote.as_ref())
            .unwrap_or(&facts.head_ref_oid);
        match BaseSince::read(root, &repo.remote, &facts.base_ref_name, number, head) {
            Ok(since) => Known::Read(since),
            Err(error) => Known::NotRead(one_line(&format!("{error:#}"))),
        }
    };
    let open_remarks = match remarks(checkout, Some(number)) {
        Ok(open) => Known::Read(open),
        Err(error) => Known::NotRead(one_line(&format!("{error:#}"))),
    };
    if let Known::NotRead(why) = &open_remarks {
        not_known.push(format!("the remarks still open: {why}"));
    }
    if let Known::NotRead(why) = &changed_on_the_base
        && !is_merged
    {
        not_known.push(format!("what changed on the base in its files: {why}"));
    }
    let is_read = stands.title.is_some();
    if !is_read {
        not_known.push(String::from(
            "what its description says, since an account this factory does not read wrote it",
        ));
    }
    Ok(Resumed {
        number,
        url: facts.url.clone(),
        reasons_not_to_go_on: reasons,
        picked_up,
        why_not_picked_up: why_not,
        by: facts.author.as_ref().map(|author| author.login.clone()),
        last_pushed: whose.last_pushed,
        issues: behind.issues,
        branch: branch_stands,
        unit,
        stands,
        changed_on_the_base,
        open_remarks,
        not_known,
        description: is_read.then_some(behind.body),
        now,
    })
}

impl Resumed {
    fn place(&self) -> String {
        let Some(picked_up) = &self.picked_up else {
            let why = self.why_not_picked_up.as_deref().unwrap_or_default();
            return format!("Nothing was checked out: {why}.");
        };
        let mut said = match picked_up.was_checked_out {
            true => format!(
                "Work in {}, where its branch {} is checked out, at {}.",
                picked_up.work_in.display(),
                picked_up.branch,
                short(&picked_up.at)
            ),
            false => format!(
                "Checked out its branch {} at {}. Work in {}.",
                picked_up.branch,
                short(&picked_up.at),
                picked_up.work_in.display()
            ),
        };
        if picked_up.behind_the_remote > 0 {
            said.push_str(&format!(
                " It lacks {} of the remote's: bring them in before the first edit.",
                commits(picked_up.behind_the_remote)
            ));
        }
        if let Some(kept_as) = &picked_up.local_commits_kept_as {
            said.push_str(&format!(
                " The local commits that the remote's lacks are kept on the branch {kept_as}."
            ));
        }
        said
    }

    fn for_the_issues(&self) -> Option<String> {
        let issues: Vec<String> = self
            .issues
            .iter()
            .map(|issue| {
                format!(
                    "{}{} {}",
                    issue.name,
                    quoted(issue.title.as_ref()),
                    issue.url
                )
            })
            .collect();
        (!issues.is_empty()).then(|| {
            format!(
                "It is for {}. The verb issue gives everything behind one.",
                issues.join(", ")
            )
        })
    }

    fn own_words(&self) -> String {
        let mut lines = self.reasons_not_to_go_on.clone();
        lines.push(self.place());
        lines.extend(self.for_the_issues());
        lines.push(self.stands.human());
        if let Known::Read(since) = &self.changed_on_the_base {
            lines.push(since.human(|at| ago(self.now, at)));
        }
        if let Known::Read(open) = &self.open_remarks {
            lines.push(open.human());
        }
        lines.extend(
            self.not_known
                .iter()
                .map(|what| format!("Not known: {}", one_line(what))),
        );
        lines.join("\n")
    }

    pub fn answer(&self) -> ToolAnswer {
        let mut answer = ToolAnswer::from(self.own_words());
        if let Some(body) = self
            .description
            .as_ref()
            .filter(|body| !body.trim().is_empty())
        {
            answer = answer.outside(
                format!("the description of pull request {}", self.number),
                cut(body, ROOM_FOR_THE_DESCRIPTION),
            );
        }
        match &self.open_remarks {
            Known::Read(open) if !open.open.is_empty() => answer.outside(
                format!("the open remarks on pull request {}", self.number),
                open.texts(),
            ),
            _ => answer,
        }
    }
}
