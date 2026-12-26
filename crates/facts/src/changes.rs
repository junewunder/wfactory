mod acts;
mod held;
mod history;
mod ignored;
mod lines;
mod link;
mod rival;
mod worked;

use std::collections::{BTreeSet, HashSet};

use anyhow::Context;
use jiff::Timestamp;
use lane::{CommitOfPullRequest, MergedPullRequest, MergedSince, pull_requests_merged_since};
use serde::Serialize;
use wf::Hand;
use wf::first_look::WorkTree;

pub use self::held::{Held, held_by_commits};
use self::history::{Commit, History, Step};
use self::ignored::ignored_by_git;
pub use self::link::{Change, Link, LinkedBy};
use self::link::{Own, link};
pub use self::rival::{Rivals, rivals};
use self::worked::Checkouts;
pub use self::worked::Worked;
use crate::rework::patches::PULL_REQUEST_MERGED;
use crate::sessions::{Sessions, Written};
use crate::tip::{Tip, tip_of_the_default_branch};

const MOST_READERS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Landed {
    pub pull_request: Option<u64>,
    pub commit: Option<String>,
    pub title: Option<String>,
    pub landed: Timestamp,
    pub sessions: Vec<Link>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LedToNothing {
    pub session: String,
    pub branch: Option<String>,
    pub files_edited: usize,
    pub last_edit: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changes {
    pub of: String,
    pub since: Timestamp,
    pub github_not_read: Option<String>,
    pub history_is_cut_short: bool,
    pub changes: Vec<Landed>,
    pub sessions_linked_to_nothing: Vec<LedToNothing>,
    pub sessions_without_a_transcript: usize,
}

fn own(commit: &Commit) -> Own {
    let is_a_merge = commit.parents.len() > 1;
    Own {
        id: commit.id.clone(),
        authored: commit.authored,
        committed: commit.committed,
        files: Some(if is_a_merge {
            Vec::new()
        } else {
            commit.files.clone()
        }),
    }
}

fn merged(pull: &MergedPullRequest, history: &History, ours: &[String]) -> Change {
    let landed_as = (pull.merge_commit.as_ref()).and_then(|id| history.commits.get(id));
    let is_from_here = pull
        .head_repository
        .as_ref()
        .is_some_and(|head| ours.iter().any(|ours| ours.eq_ignore_ascii_case(head)));
    let of_github = |commit: &CommitOfPullRequest| Own {
        id: commit.oid.clone(),
        authored: commit.authored_at,
        committed: commit.authored_at,
        files: None,
    };
    Change {
        pull_request: Some(pull.number),
        commit: pull.merge_commit.clone(),
        title: landed_as.map(|commit| commit.title.clone()),
        landed: pull.merged_at,
        branch: is_from_here.then(|| pull.head_branch.clone()),
        files: landed_as.map_or_else(Vec::new, |commit| commit.files.clone()),
        own: pull
            .commits
            .iter()
            .map(|commit| {
                let known = history.commits.get(&commit.oid);
                known.map_or_else(|| of_github(commit), own)
            })
            .collect(),
    }
}

pub fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn number_merged(subject: &str) -> Option<u64> {
    let (number, _) = subject.strip_prefix(PULL_REQUEST_MERGED)?.split_once(' ')?;
    number.parse().ok()
}

fn branch_merged<'s>(subject: &'s str, ours: &[String]) -> Option<&'s str> {
    let (_, from) = subject
        .strip_prefix(PULL_REQUEST_MERGED)?
        .split_once(" from ")?;
    let of_an_owner = from.split_once('/').filter(|(owner, _)| {
        ours.iter()
            .filter_map(|ours| ours.split_once('/'))
            .any(|(ours, _)| ours.eq_ignore_ascii_case(owner))
    });
    Some(of_an_owner.map_or(from, |(_, branch)| branch))
}

fn number_at_the_end(subject: &str) -> Option<u64> {
    let (_, number) = subject.strip_suffix(')')?.rsplit_once("(#")?;
    number.parse().ok()
}

fn in_git(step: &Step, history: &History, ours: &[String], github_was_read: bool) -> Change {
    let commit = &history.commits[&step.commit];
    let pull_request = number_merged(&commit.subject).or_else(|| {
        let by_its_end = number_at_the_end(&commit.subject);
        by_its_end.filter(|_| !github_was_read)
    });
    let is_a_merge = commit.parents.len() > 1;
    let itself = (!is_a_merge).then_some(&step.commit);
    Change {
        pull_request,
        commit: Some(step.commit.clone()),
        title: Some(commit.title.clone()),
        landed: commit.committed,
        branch: branch_merged(&commit.subject, ours).map(str::to_owned),
        files: commit.files.clone(),
        own: step
            .brought
            .iter()
            .chain(itself)
            .map(|id| own(&history.commits[id]))
            .collect(),
    }
}

fn landed(github: Option<&MergedSince>, history: &History, ours: &[String]) -> Vec<Change> {
    let pulls = github.map_or(&[][..], |github| &github.pull_requests);
    let numbers: HashSet<u64> = pulls.iter().map(|pull| pull.number).collect();
    let of_pulls: HashSet<&str> = pulls
        .iter()
        .flat_map(|pull| {
            let own = pull.commits.iter().map(|commit| commit.oid.as_str());
            own.chain(pull.merge_commit.as_deref())
        })
        .collect();
    let written: HashSet<(i64, &str)> = pulls
        .iter()
        .flat_map(|pull| &pull.commits)
        .map(|commit| (commit.authored_at.as_second(), commit.subject.as_str()))
        .collect();
    let is_of_a_pull = |step: &Step| {
        let commit = &history.commits[&step.commit];
        std::iter::once(&step.commit)
            .chain(&step.brought)
            .any(|id| of_pulls.contains(id.as_str()))
            || written.contains(&(commit.authored.as_second(), commit.subject.as_str()))
            || number_merged(&commit.subject).is_some_and(|number| numbers.contains(&number))
    };
    let beside = history.steps.iter().filter(|step| !is_of_a_pull(step));
    let mut changes: Vec<Change> = pulls
        .iter()
        .map(|pull| merged(pull, history, ours))
        .chain(beside.map(|step| in_git(step, history, ours, github.is_some())))
        .collect();
    changes.sort_by_key(|change| std::cmp::Reverse(change.landed));
    changes
}

fn read_each(
    written: &[Written],
    checkouts: &Checkouts,
    ours: &[String],
) -> anyhow::Result<Vec<Worked>> {
    let readers = std::thread::available_parallelism().map_or(1, usize::from);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let read_some = || {
        let mut read = Vec::new();
        while let Some(one) = written.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
            read.push(Worked::read(one, checkouts, ours)?);
        }
        anyhow::Ok(read)
    };
    let mut worked = Vec::new();
    std::thread::scope(|scope| {
        let reading: Vec<_> = (0..readers.min(MOST_READERS))
            .map(|_| scope.spawn(read_some))
            .collect();
        for read in reading {
            let read = read
                .join()
                .map_err(|_| anyhow::anyhow!("a reader of transcripts panicked"))?;
            worked.extend(read?);
        }
        anyhow::Ok(())
    })?;
    worked.sort_by(|one, other| (one.first, &one.session).cmp(&(other.first, &other.session)));
    Ok(worked)
}

fn branches_there(tree: &WorkTree, remote: &str) -> anyhow::Result<HashSet<String>> {
    let of_the_remote = format!("refs/remotes/{remote}/");
    let named = tree.git(
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/",
            &of_the_remote,
        ],
        None,
        None,
    )?;
    Ok(String::from_utf8_lossy(&named)
        .lines()
        .filter_map(|name| {
            let short = name
                .strip_prefix("refs/heads/")
                .or_else(|| name.strip_prefix(&of_the_remote))?;
            Some(short.to_owned())
        })
        .collect())
}

fn led_to_nothing(
    worked: &Worked,
    since: Timestamp,
    default_branch: &str,
    there: &HashSet<String>,
) -> Option<LedToNothing> {
    let last_edit = worked.edits.iter().map(|edit| edit.at).max()?;
    let files: BTreeSet<&str> = (worked.edits.iter())
        .map(|edit| edit.file.as_str())
        .collect();
    let branch = worked
        .last_branch()
        .filter(|branch| *branch != default_branch && there.contains(*branch))
        .map(str::to_owned);
    (last_edit >= since).then(|| LedToNothing {
        session: worked.session.clone(),
        branch,
        files_edited: files.len(),
        last_edit,
    })
}

pub struct LinkedChanges {
    pub tree: WorkTree,
    pub tip: Tip,
    pub default: lane::Repo,
    pub github_not_read: Option<String>,
    pub history_is_cut_short: bool,
    pub landed: Vec<Change>,
    pub links: Vec<Vec<Link>>,
    pub worked: Vec<Worked>,
}

pub fn linked_changes(
    hand: &Hand<'_, ()>,
    sessions: &Sessions,
    since: Timestamp,
) -> anyhow::Result<LinkedChanges> {
    let root = hand.root()?;
    let tree = WorkTree::around(root)
        .context("this factory runs in no git checkout, so there are no changes to read")?;
    let tip = tip_of_the_default_branch(hand, |args| {
        let answer = tree.git(args, None, None)?;
        Ok(String::from_utf8_lossy(&answer).into_owned())
    })?;
    let default = hand.default_branch()?;
    let mut history = History::since(&tree, &tip.reference, since)?;
    let mut ours: Vec<String> = lane::github_repositories(root, None)
        .into_iter()
        .flatten()
        .collect();
    let gh = hand.gh().impatient();
    let github = pull_requests_merged_since(&gh, root, &default.branch, since);
    let (github, github_not_read) = match github {
        Ok(read) => (Some(read), None),
        Err(error) => (None, Some(on_one_line(&error.to_string()))),
    };
    if let Some(github) = &github {
        ours.push(github.repository.clone());
        let ids: Vec<&str> = github
            .pull_requests
            .iter()
            .flat_map(|pull| {
                let own = pull.commits.iter().map(|commit| commit.oid.as_str());
                own.chain(pull.merge_commit.as_deref())
            })
            .collect();
        history.also_read(&tree, &ids)?;
    }
    let landed = landed(github.as_ref(), &history, &ours);

    let began = landed.iter().map(Change::began).min();
    let written = sessions.written_since(began.map_or(since, |began| began.min(since)))?;
    let checkouts = Checkouts::new(sessions.work_trees());
    let mut worked = read_each(&written, &checkouts, &ours)?;
    let ignored = ignored_by_git(&tree, &worked)?;
    for worked in &mut worked {
        worked.edits.retain(|edit| !ignored.contains(&edit.file));
    }
    let links = link(&landed, &worked);
    Ok(LinkedChanges {
        tree,
        tip,
        default,
        github_not_read,
        history_is_cut_short: history.is_cut_short,
        landed,
        links,
        worked,
    })
}

pub fn changes(
    hand: &Hand<'_, ()>,
    sessions: &Sessions,
    since: Timestamp,
) -> anyhow::Result<Changes> {
    let LinkedChanges {
        tree,
        tip,
        default,
        github_not_read,
        history_is_cut_short,
        landed,
        links,
        worked,
    } = linked_changes(hand, sessions, since)?;
    let linked: HashSet<&str> = links
        .iter()
        .flatten()
        .map(|link| link.session.as_str())
        .collect();
    let there = branches_there(&tree, &default.remote)?;
    let mut nothing: Vec<LedToNothing> = worked
        .iter()
        .filter(|worked| !linked.contains(worked.session.as_str()))
        .filter_map(|worked| led_to_nothing(worked, since, &default.branch, &there))
        .collect();
    nothing.sort_by_key(|one| std::cmp::Reverse(one.last_edit));
    Ok(Changes {
        of: tip.shown_as,
        since,
        github_not_read,
        history_is_cut_short,
        changes: landed
            .into_iter()
            .zip(links)
            .map(|(change, sessions)| Landed {
                pull_request: change.pull_request,
                commit: change.commit,
                title: change.title,
                landed: change.landed,
                sessions,
            })
            .collect(),
        sessions_linked_to_nothing: nothing,
        sessions_without_a_transcript: sessions.that_edited_and_are_gone(since)?,
    })
}

#[cfg(test)]
mod tests {
    use super::{branch_merged, number_merged};

    #[test]
    fn a_merge_names_its_branch_with_or_without_the_owner_before_it() {
        let ours = [String::from("O/r")];
        for (from, branch) in [
            ("o/greet", "greet"),
            ("o/wf/greet", "wf/greet"),
            ("wf/greet", "wf/greet"),
            ("greet", "greet"),
        ] {
            let subject = format!("Merge pull request #7 from {from}");
            assert_eq!(number_merged(&subject), Some(7));
            assert_eq!(branch_merged(&subject, &ours), Some(branch), "{from}");
        }
        assert_eq!(number_merged("Merge branch 'greet'"), None);
    }
}
