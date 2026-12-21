use std::collections::BTreeSet;
use std::path::Path;

use crate::fence::{Spliced, branch_tips_claims_were_cut_from, fence_key, splice};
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
    ) -> Result<Vec<String>, Error> {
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
        let mut cuts = vec!["merge-base", "--all", head];
        cuts.extend(present.lines());
        let mut dropped = Vec::new();
        for cut in git.run(dir, &cuts)?.lines() {
            if !is_ancestor(&git, dir, cut, onto)? {
                dropped.push(cut.to_owned());
            }
        }
        Ok(dropped)
    }

    pub(crate) fn splice_onto(
        &self,
        dir: &Path,
        fence: Option<&tracker::Fence>,
        from: &str,
        onto: &str,
        dropped: &[String],
    ) -> Result<Option<String>, Error> {
        let git = self.git();
        let key = fence.map(fence_key);
        let spliced = splice(&git, dir, key.as_deref(), onto, dropped, from)?;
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

    pub(crate) fn log_rewound(&self, dropped: &[String], onto: &str) {
        for cut in dropped {
            tracing::warn!(
                name: "base.rewound",
                unit = self.unit.id.0,
                attempt = self.attempt,
                branch = self.repo.branch,
                cut_from = cut,
                onto,
                "base.rewound"
            );
        }
    }
}
