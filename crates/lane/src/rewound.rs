use std::collections::BTreeSet;
use std::path::Path;

use crate::fence::{Spliced, splice};
use crate::git::failed;
use crate::pull_request::is_ancestor;
use crate::{Cx, Error};

const TIPS_ITS_WORK_TREES_WERE_CUT_FROM: &str = "
SELECT json_extract(result, '$.base') AS tip FROM effect
 WHERE unit = ?1 AND kind IN ('workspace', 'workspace_at_tip') AND tip IS NOT NULL";

impl Cx<'_> {
    pub(crate) fn dropped_under(
        &self,
        dir: &Path,
        head: &str,
        onto: &str,
    ) -> Result<Vec<String>, Error> {
        let git = self.git();
        let mut tips = self.tips_the_branch_had(dir)?;
        let cut_from = self
            .store
            .sql()?
            .prepare(TIPS_ITS_WORK_TREES_WERE_CUT_FROM)?
            .query_map([self.unit.id.0], |row| row.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        tips.extend(cut_from);
        let mut present = vec!["rev-list", "--no-walk", "--ignore-missing", onto];
        present.extend(tips.iter().map(String::as_str));
        let present = git.run(dir, &present)?;
        let mut shared = vec!["merge-base", "--all", head];
        shared.extend(present.lines());
        let ran = git.ran(dir, &shared)?;
        if !matches!(ran.code, Some(0 | 1)) {
            return Err(failed(dir, &shared, &ran).into());
        }
        let mut dropped = Vec::new();
        for tip in ran.stdout.lines() {
            if !is_ancestor(&git, dir, tip, onto)? {
                tracing::warn!(
                    name: "base.rewound",
                    unit = self.unit.id.0,
                    attempt = self.attempt,
                    branch = self.repo.branch,
                    cut_from = tip,
                    onto,
                    "base.rewound"
                );
                dropped.push(tip.to_owned());
            }
        }
        Ok(dropped)
    }

    fn tips_the_branch_had(&self, dir: &Path) -> Result<BTreeSet<String>, Error> {
        let git = self.git();
        let tracking = format!("refs/remotes/{}/{}", self.repo.remote, self.repo.branch);
        let logged = git.run(dir, &["log", "-g", "--format=%H", &tracking, "--"])?;
        let mut tips: BTreeSet<String> = logged.lines().map(str::to_owned).collect();
        let before_the_log = format!("{tracking}@{{{}}}", logged.lines().count());
        let before = git.ran(dir, &["rev-parse", "--verify", "--quiet", &before_the_log])?;
        if before.code == Some(0) {
            tips.insert(before.stdout.trim().to_owned());
        }
        Ok(tips)
    }

    pub(crate) fn put_onto(
        &self,
        dir: &Path,
        from: &str,
        onto: &str,
        dropped: &[String],
    ) -> Result<Option<String>, Error> {
        let git = self.git();
        if dropped.is_empty() {
            return Ok(git.rebase(dir, onto)?);
        }
        let Spliced::Onto { tip, .. } = splice(&git, dir, None, onto, dropped, from)? else {
            return Ok(None);
        };
        git.run(dir, &["reset", "-q", "--hard", &tip])?;
        Ok(Some(tip))
    }
}
