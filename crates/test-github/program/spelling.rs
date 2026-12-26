use crate::words::Words;
use crate::{Answer, Refused};

struct Known {
    call: (&'static str, &'static str),
    with_a_value: &'static [&'static str],
    alone: &'static [&'static str],
}

const LISTS: &[&str] = &[
    "--base", "--head", "--jq", "--json", "--label", "--limit", "--repo", "--search", "--state",
];
const VIEWS: &[&str] = &["--jq", "--json", "--repo"];
const KNOWN: [Known; 13] = [
    Known::of("pr", "list", LISTS, &[]),
    Known::of("pr", "view", VIEWS, &[]),
    Known::of(
        "pr",
        "create",
        &["--base", "--body", "--head", "--repo", "--title"],
        &["--draft"],
    ),
    Known::of(
        "pr",
        "edit",
        &["--base", "--body", "--repo", "--title"],
        &[],
    ),
    Known::of("pr", "comment", &["--body", "--repo"], &[]),
    Known::of("pr", "ready", &["--repo"], &[]),
    Known::of(
        "pr",
        "merge",
        &["--match-head-commit", "--repo"],
        &["--merge", "--rebase", "--squash"],
    ),
    Known::of("pr", "close", &["--comment", "--repo"], &[]),
    Known::of("issue", "list", LISTS, &[]),
    Known::of("issue", "view", VIEWS, &[]),
    Known::of(
        "issue",
        "create",
        &["--body", "--label", "--repo", "--title"],
        &[],
    ),
    Known::of("issue", "comment", &["--body", "--repo"], &[]),
    Known::of("issue", "close", &["--comment", "--repo"], &[]),
];

const OF_BOTH: [&str; 15] = [
    "assignees",
    "author",
    "body",
    "closed",
    "closedAt",
    "comments",
    "createdAt",
    "id",
    "labels",
    "milestone",
    "number",
    "state",
    "title",
    "updatedAt",
    "url",
];
const OF_A_PULL_REQUEST: [&str; 26] = [
    "additions",
    "autoMergeRequest",
    "baseRefName",
    "baseRefOid",
    "changedFiles",
    "closingIssuesReferences",
    "commits",
    "deletions",
    "files",
    "headRefName",
    "headRefOid",
    "headRepository",
    "headRepositoryOwner",
    "isCrossRepository",
    "isDraft",
    "latestReviews",
    "maintainerCanModify",
    "mergeCommit",
    "mergeStateStatus",
    "mergeable",
    "mergedAt",
    "mergedBy",
    "reviewDecision",
    "reviewRequests",
    "reviews",
    "statusCheckRollup",
];
const OF_AN_ISSUE: [&str; 6] = [
    "blockedBy",
    "blocking",
    "closedByPullRequestsReferences",
    "parent",
    "stateReason",
    "subIssues",
];

impl Known {
    const fn of(
        group: &'static str,
        verb: &'static str,
        with_a_value: &'static [&'static str],
        alone: &'static [&'static str],
    ) -> Known {
        Known {
            call: (group, verb),
            with_a_value,
            alone,
        }
    }
}

pub fn is_right(group: &str, verb: &str, rest: &Words) -> Answer {
    let Some(known) = KNOWN.iter().find(|known| known.call == (group, verb)) else {
        return Ok(());
    };
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        if known.with_a_value.contains(&word) {
            words.next();
        } else if word.starts_with('-') && !known.alone.contains(&word) {
            return Err(Refused::does_not_know(&format!("{group} {verb} {word}")));
        }
    }
    let of_its_own: &[&str] = match group {
        "pr" => &OF_A_PULL_REQUEST,
        _ => &OF_AN_ISSUE,
    };
    let asked = rest.flag("--json")?.unwrap_or_default().split(',');
    for field in asked.filter(|field| !field.is_empty()) {
        if !OF_BOTH.contains(&field) && !of_its_own.contains(&field) {
            return Err(Refused::does_not_know(&format!(
                "{group} {verb} --json {field}"
            )));
        }
    }
    Ok(())
}
