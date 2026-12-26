use std::collections::BTreeSet;
use std::path::Path;

use store::Store;

use crate::fence::CLAIM_TRAILER;
use crate::git::Git;
use crate::work_start::STARTED_BY_TRAILER;
use crate::{DEFAULT_GIT_LIMIT, Error};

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

impl UnitsBranches {
    pub fn in_store(store: &Store) -> Result<UnitsBranches, Error> {
        Ok(UnitsBranches {
            named_in_the_store: tracker::branch_owners(store.sql()?)?.into_keys().collect(),
        })
    }

    pub fn has(&self, root: &Path, branch: &str, commit: &str) -> Result<bool, Error> {
        if !branch.starts_with(tracker::BRANCH_PREFIX) {
            return Ok(false);
        }
        let claim = format!("--grep=^{CLAIM_TRAILER}: ");
        let args = ["log", "-1", "--first-parent", &claim, "--format=%B", commit];
        let message = Git::limited_to(DEFAULT_GIT_LIMIT).run(root, &args)?;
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
