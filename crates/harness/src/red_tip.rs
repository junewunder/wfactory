use std::collections::BTreeMap;
use std::process::{Command, Stdio};

use wf::{FailedAt, Hand, IssueHold, ListedIssues};

use crate::red_base::RedBase;

const REMOTE: &str = "origin";
const BRANCH: &str = "main";
pub const TIP: &str = "refs/remotes/origin/main";

pub fn holds(listed: &ListedIssues<'_>) -> Result<BTreeMap<u64, IssueHold>, String> {
    holds_with(&RedBase::from_env()?, listed)
}

fn holds_with(
    red_base: &RedBase,
    listed: &ListedIssues<'_>,
) -> Result<BTreeMap<u64, IssueHold>, String> {
    if red_base.is_strict() {
        return Ok(BTreeMap::new());
    }
    let failed = listed
        .failed_at(TIP, &crate::check())
        .map_err(|error| error.to_string())?;
    let Some(failed) = failed else {
        return Ok(BTreeMap::new());
    };
    let hold = IssueHold {
        cause: format!("{} fails at {}", crate::check().name, failed.commit),
        why: reason(&failed),
        waits_on: vec![format!("a mended {BRANCH}")],
    };
    Ok(listed
        .open
        .iter()
        .map(|issue| (issue.number, hold.clone()))
        .collect())
}

fn reason(failed: &FailedAt) -> String {
    let failures = if failed.failures.is_empty() {
        format!("no failed test is named, see unit {}", failed.unit)
    } else {
        failed.failures.join(", ")
    };
    let check = crate::check().name;
    format!(
        "a mended {BRANCH}, which fails {check} at {}: {failures}. This ends once {BRANCH} moves or {check} passes at that commit. A take by key still starts a repair",
        failed.commit
    )
}

pub fn look_for_a_new_tip(hand: &mut Hand<'_>) -> Result<(), String> {
    if RedBase::from_env()?.is_strict() {
        return Ok(());
    }
    let failed = hand
        .failed_at(TIP, &crate::check())
        .map_err(|error| format!("{error:#}"))?;
    if failed.is_none() {
        return Ok(());
    }
    let root = hand.root().map_err(|error| error.to_string())?;
    let fetched = Command::new("git")
        .args(["fetch", "-q", REMOTE, BRANCH])
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot run git in {}: {error}", root.display()))?;
    if fetched.status.success() {
        return Ok(());
    }
    Err(format!(
        "cannot fetch {BRANCH} from {REMOTE}, so new issues stay held until it is fetched: {}",
        String::from_utf8_lossy(&fetched.stderr).trim()
    ))
}

#[cfg(test)]
mod tests;
