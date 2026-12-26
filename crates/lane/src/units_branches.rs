use std::collections::BTreeSet;
use std::path::Path;

use store::Store;

use crate::fence::CLAIM_TRAILER;
use crate::git::Git;
use crate::work_start::STARTED_BY_TRAILER;
use crate::{DEFAULT_GIT_LIMIT, Error};

const GIT: Git<'static> = Git::limited_to(DEFAULT_GIT_LIMIT);

#[derive(Debug, Clone, Default)]
pub struct UnitsBranches {
    named_in_the_store: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClaimedBy {
    ALane,
    ASession,
}

fn claimed_by(message: &str) -> Option<ClaimedBy> {
    let has = |trailer: &str| {
        message.lines().any(|line| {
            line.strip_prefix(trailer)
                .is_some_and(|rest| rest.starts_with(':'))
        })
    };
    has(CLAIM_TRAILER).then(|| match has(STARTED_BY_TRAILER) {
        true => ClaimedBy::ASession,
        false => ClaimedBy::ALane,
    })
}

struct Claim {
    commit: String,
    message: String,
}

fn claims_in(root: &Path, range: &[&str]) -> Result<Vec<Claim>, Error> {
    let claims = format!("--grep=^{CLAIM_TRAILER}: ");
    let mut args = vec!["log", "--first-parent", &claims, "--format=%H%x00%B%x1e"];
    args.extend(range);
    let shown = GIT.run(root, &args)?;
    let records = shown.split('\u{1e}');
    Ok(records
        .filter_map(|record| record.trim_start().split_once('\0'))
        .map(|(commit, message)| Claim {
            commit: commit.to_owned(),
            message: message.to_owned(),
        })
        .collect())
}

fn has_commits(root: &Path, range: &[&str]) -> Result<bool, Error> {
    let mut args = vec!["rev-list", "--first-parent", "--max-count=1"];
    args.extend(range);
    Ok(!GIT.run(root, &args)?.is_empty())
}

fn landed_claim_of(root: &Path, branch: &str, tip: &str) -> Result<Option<Claim>, Error> {
    let names_it = |claim: &Claim| {
        claim.message.lines().any(|line| {
            line.strip_prefix(CLAIM_TRAILER)
                .and_then(|rest| rest.strip_prefix(": "))
                .is_some_and(|key| tracker::branch_from_key(key) == branch)
        })
    };
    for claim in claims_in(root, &[tip])?.into_iter().filter(names_it) {
        if changes_nothing(root, &claim.commit)? {
            return Ok(Some(claim));
        }
    }
    Ok(None)
}

fn changes_nothing(root: &Path, commit: &str) -> Result<bool, Error> {
    let parent = format!("{commit}^");
    let args = ["diff-tree", "--quiet", &parent, commit];
    Ok(GIT.ran(root, &args)?.code == Some(0))
}

impl UnitsBranches {
    pub fn in_store(store: &Store) -> Result<UnitsBranches, Error> {
        Ok(UnitsBranches {
            named_in_the_store: tracker::branch_owners(store.sql()?)?.into_keys().collect(),
        })
    }

    pub fn has(
        &self,
        root: &Path,
        bases: &[String],
        branch: &str,
        commit: &str,
    ) -> Result<bool, Error> {
        if !branch.starts_with(tracker::BRANCH_PREFIX) {
            return Ok(false);
        }
        let not_of_a_base: Vec<String> = bases.iter().map(|base| format!("^{base}")).collect();
        let mut own = vec!["--exclude-first-parent-only", commit];
        own.extend(not_of_a_base.iter().map(String::as_str));
        let claim = match claims_in(root, &own)?.into_iter().next() {
            Some(claim) => Some(claim),
            None if has_commits(root, &own)? => None,
            None => landed_claim_of(root, branch, commit)?,
        };
        let message = claim.map(|claim| claim.message).unwrap_or_default();
        Ok(self.has_with_claim(branch, &message))
    }

    pub fn has_with_claim(&self, branch: &str, message: &str) -> bool {
        let Some(name) = branch.strip_prefix(tracker::BRANCH_PREFIX) else {
            return false;
        };
        match claimed_by(message) {
            Some(by) => by == ClaimedBy::ALane,
            None => {
                name.starts_with(tracker::STORE_UNIT_WORD)
                    || self.named_in_the_store.contains(branch)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::UnitsBranches;

    #[test]
    fn a_wf_branch_is_a_units_unless_a_session_claimed_it_or_nothing_says_so() {
        let known = UnitsBranches {
            named_in_the_store: [String::from("wf/github-o-r-3")].into(),
        };
        let of_another_store = tracker::branch_in_store("ab12", tracker::UnitId(7));
        let lane = "Take o/r#3\n\nWf-Claim: github:o/r#3\nWf-Claimed-By: lane-1 a";
        let session = "Start o/r#3\n\nWf-Claim: github:o/r#3\nWf-Started-By: ada";
        for (branch, message, is_a_units) in [
            ("wf/github-o-r-3", lane, true),
            ("wf/github-o-r-3", session, false),
            ("wf/github-o-r-3", "Mend the lamp", true),
            ("wf/github-o-r-4", "Mend the lamp", false),
            (&of_another_store, "Mend the lamp", true),
            ("wf/github-o-r-4", "It names Wf-Claim: in its text", false),
            ("mend-the-lamp", lane, false),
        ] {
            assert_eq!(
                known.has_with_claim(branch, message),
                is_a_units,
                "{branch} {message}"
            );
        }
    }
}
