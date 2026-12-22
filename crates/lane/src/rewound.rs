use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::fence::{Spliced, branch_tips_claims_were_cut_from, fence_key, splice, without_replays};
use crate::git::Git;
use crate::pull_request::is_ancestor;
use crate::{Cx, Error};

const TIPS_THE_UNIT_WAS_PUT_ON: &str = "
SELECT json_extract(result, '$.base') AS tip FROM effect
 WHERE unit = ?1 AND kind IN ('workspace', 'workspace_at_tip') AND tip IS NOT NULL
UNION
SELECT json_extract(result, '$.onto') AS tip FROM effect
 WHERE unit = ?1 AND kind IN ('rebase', 'rebase_start', 'rebase_onto_tip') AND tip IS NOT NULL";

const THE_BRANCH_WAS_REWOUND_UNDER_THE_UNIT: &str = "
SELECT EXISTS (
  SELECT 1 FROM effect
   WHERE unit = ?1 AND kind IN ('rebase', 'rebase_start')
     AND json_extract(result, '$.rewound'))";

const WHAT_A_REPLAY_KEEPS: &str = "--format=%H%x00%an%x00%ae%x00%at%x00%s";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DroppedCommit {
    pub commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replayed_as: Option<String>,
}

impl std::fmt::Display for DroppedCommit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.replayed_as {
            Some(replay) => write!(f, "{} (replayed in this work as {replay})", self.commit),
            None => f.write_str(&self.commit),
        }
    }
}

fn replays_of(
    git: &Git,
    dir: &Path,
    tips: &str,
    cuts: &[String],
    [head, onto]: [&str; 2],
) -> Result<Vec<DroppedCommit>, Error> {
    let mut known = vec!["log", WHAT_A_REPLAY_KEEPS];
    known.extend(tips.lines());
    known.extend(["--not", onto]);
    let known = git.run(dir, &known)?;
    let known: BTreeMap<&str, &str> = known
        .lines()
        .filter_map(|line| line.split_once('\0'))
        .map(|(commit, kept)| (kept, commit))
        .collect();
    if known.is_empty() {
        return Ok(Vec::new());
    }
    let mut own = vec!["log", "--min-parents=1", WHAT_A_REPLAY_KEEPS, head];
    own.extend(["--not", onto]);
    own.extend(cuts.iter().map(String::as_str));
    Ok(git
        .run(dir, &own)?
        .lines()
        .filter_map(|line| line.split_once('\0'))
        .filter_map(|(replay, kept)| {
            known.get(kept).map(|commit| DroppedCommit {
                commit: (*commit).to_owned(),
                replayed_as: Some(replay.to_owned()),
            })
        })
        .collect())
}

fn cuts_among(dropped: &[DroppedCommit]) -> Vec<String> {
    dropped
        .iter()
        .filter(|one| one.replayed_as.is_none())
        .map(|one| one.commit.clone())
        .collect()
}

impl Cx<'_> {
    pub(crate) fn was_rewound(&self) -> Result<bool, Error> {
        Ok(self.store.sql()?.query_row(
            THE_BRANCH_WAS_REWOUND_UNDER_THE_UNIT,
            [self.unit.id.0],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn dropped_under(
        &self,
        dir: &Path,
        head: &str,
        onto: &str,
    ) -> Result<Vec<DroppedCommit>, Error> {
        let git = self.git();
        let tracking = format!("refs/remotes/{}/{}", self.repo.remote, self.repo.branch);
        let seen = git.run(dir, &["log", "-g", "--format=%H", &tracking, "--"])?;
        let mut tips = self
            .store
            .sql()?
            .prepare(TIPS_THE_UNIT_WAS_PUT_ON)?
            .query_map([self.unit.id.0], |row| row.get(0))?
            .collect::<Result<BTreeSet<String>, _>>()?;
        tips.extend(seen.lines().map(str::to_owned));
        tips.insert(onto.to_owned());
        if let Some(fence) = tracker::fence_of(self.store.sql()?, self.unit.id)? {
            tips.extend(branch_tips_claims_were_cut_from(
                &git,
                dir,
                &fence_key(&fence),
                [head, &fence.claim],
                onto,
            )?);
        }
        let mut present = vec!["rev-list", "--no-walk", "--ignore-missing"];
        present.extend(tips.iter().map(String::as_str));
        let present = git.run(dir, &present)?;
        let mut merge_bases = vec!["merge-base", "--all", head];
        merge_bases.extend(present.lines());
        let mut cuts = Vec::new();
        for cut in git.run(dir, &merge_bases)?.lines() {
            if !is_ancestor(&git, dir, cut, onto)? {
                cuts.push(cut.to_owned());
            }
        }
        let replays = replays_of(&git, dir, &present, &cuts, [head, onto])?;
        Ok(cuts
            .into_iter()
            .map(|commit| DroppedCommit {
                commit,
                replayed_as: None,
            })
            .chain(replays)
            .collect())
    }

    pub(crate) fn splice_onto(
        &self,
        dir: &Path,
        fence: Option<&tracker::Fence>,
        from: &str,
        onto: &str,
        dropped: &[DroppedCommit],
    ) -> Result<Option<String>, Error> {
        let git = self.git();
        let key = fence.map(fence_key);
        let cuts = cuts_among(dropped);
        let replays: BTreeSet<&str> = dropped
            .iter()
            .filter_map(|one| one.replayed_as.as_deref())
            .collect();
        let Some(own) = without_replays(&git, dir, onto, &cuts, &replays, from)? else {
            return Ok(None);
        };
        let spliced = splice(&git, dir, key.as_deref(), onto, &cuts, &own)?;
        let Spliced::Onto {
            tip,
            claims_dropped,
        } = spliced
        else {
            return Ok(None);
        };
        if tip != from {
            git.run(dir, &["reset", "-q", "--hard", &tip])?;
        }
        if claims_dropped > 0 {
            tracing::info!(
                name: "land.claim_dropped",
                unit = self.unit.id.0,
                attempt = self.attempt,
                claim = fence.map(|fence| fence.claim.as_str()),
                from,
                head = tip,
                "land.claim_dropped"
            );
        }
        Ok(Some(tip))
    }

    pub(crate) fn log_rewound(&self, dropped: &[DroppedCommit], onto: &str) {
        for one in dropped {
            tracing::warn!(
                name: "base.rewound",
                unit = self.unit.id.0,
                attempt = self.attempt,
                branch = self.repo.branch,
                cut_from = one.commit,
                replayed_as = one.replayed_as.as_deref(),
                onto,
                "base.rewound"
            );
        }
    }
}
