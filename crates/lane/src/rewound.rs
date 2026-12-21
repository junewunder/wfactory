use std::collections::BTreeSet;
use std::path::Path;

use crate::pull_request::is_ancestor;
use crate::{Cx, Error};

const TIPS_THE_UNIT_WAS_PUT_ON: &str = "
SELECT json_extract(result, '$.base') AS tip FROM effect
 WHERE unit = ?1 AND kind IN ('workspace', 'workspace_at_tip') AND tip IS NOT NULL
UNION
SELECT json_extract(result, '$.onto') AS tip FROM effect
 WHERE unit = ?1 AND kind IN ('rebase', 'rebase_onto_tip') AND tip IS NOT NULL";

impl Cx<'_> {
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
