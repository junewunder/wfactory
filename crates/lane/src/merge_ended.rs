use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::clock::Clock;
use crate::git::{Git, Ran};
use crate::pull_request::{
    Gh, MergeMethod, STALE_HEAD_PAUSE, UNANSWERED_MERGE_PAUSE, behind, still_reports_earlier_head,
};

const MERGE_COMMIT_CANNOT_BE_MADE: &str = "the merge commit cannot be cleanly created";
const BASE_BRANCH_WAS_MODIFIED: &str = "Base branch was modified";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "merge", rename_all = "snake_case")]
pub enum MergeEnded {
    Merged { commit: String },
    Moved { head: String },
    Queued,
    Conflicts,
    Undecided { why: String },
    AwaitsAReview,
    Refused { why: String },
}

#[derive(Clone, Copy)]
pub struct MergeAsk<'a> {
    pub gh: &'a Gh,
    pub git: &'a Git<'a>,
    pub clock: &'a dyn Clock,
    pub root: &'a Path,
    pub number: u64,
    pub head: &'a str,
    pub method: MergeMethod,
}

impl MergeAsk<'_> {
    pub fn ended(&self) -> Result<MergeEnded, Error> {
        self.ended_with_body(None)
    }

    pub(crate) fn ended_with_body(&self, body: Option<&str>) -> Result<MergeEnded, Error> {
        let number = self.number.to_string();
        let mut args = vec![
            "pr",
            "merge",
            &number,
            self.method.flag(),
            "--match-head-commit",
            self.head,
        ];
        if self.method == MergeMethod::Squash
            && let Some(body) = body
        {
            args.extend(["--body", body]);
        }
        let ran = self.gh.ran(self.root, &args)?;
        self.read_after(Some(ran))
    }

    pub(crate) fn ended_without_asking(&self) -> Result<MergeEnded, Error> {
        self.read_after(None)
    }

    fn read_after(&self, ran: Option<Ran>) -> Result<MergeEnded, Error> {
        let viewed = self.gh.view(self.root, self.number)?;
        let merged = viewed.state.eq_ignore_ascii_case("MERGED");
        let awaits_a_review = viewed.awaits_a_review();
        if let Some(commit) = viewed
            .merge_commit
            .map(|merged| merged.oid)
            .filter(|oid| merged && !oid.is_empty())
        {
            return Ok(MergeEnded::Merged { commit });
        }
        let Some(ran) = ran.filter(|ran| !merged && ran.code != Some(0)) else {
            return Ok(MergeEnded::Queued);
        };
        if !viewed.head_ref_oid.is_empty() && viewed.head_ref_oid != self.head {
            if behind(self.git, self.root, &viewed.head_ref_oid, self.head) {
                self.clock.sleep(STALE_HEAD_PAUSE);
                return Ok(MergeEnded::Undecided {
                    why: still_reports_earlier_head(self.number, &viewed.head_ref_oid, self.head),
                });
            }
            return Ok(MergeEnded::Moved {
                head: viewed.head_ref_oid,
            });
        }
        if viewed.mergeable.eq_ignore_ascii_case("CONFLICTING")
            || ran.stderr.contains(MERGE_COMMIT_CANNOT_BE_MADE)
        {
            return Ok(MergeEnded::Conflicts);
        }
        if awaits_a_review {
            return Ok(MergeEnded::AwaitsAReview);
        }
        let why = ran.stderr.trim().to_owned();
        if crate::outage::unanswered_in(&why).is_some() {
            self.clock.sleep(UNANSWERED_MERGE_PAUSE);
            return Ok(MergeEnded::Undecided { why });
        }
        if !viewed.mergeable.eq_ignore_ascii_case("MERGEABLE")
            || why.contains(BASE_BRANCH_WAS_MODIFIED)
        {
            return Ok(MergeEnded::Undecided { why });
        }
        Ok(MergeEnded::Refused { why })
    }
}
