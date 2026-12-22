use std::collections::BTreeSet;
use std::path::Path;

use crate::fence::{Spliced, splice};
use crate::git::failed;
use crate::pull_request::is_ancestor;
use crate::{Cx, Error};

const TIPS_ITS_WORK_TREES_WERE_CUT_FROM: &str = "
SELECT json_extract(result, '$.base') AS tip FROM effect
 WHERE unit = ?1 AND kind IN ('workspace', 'workspace_at_tip') AND tip IS NOT NULL";

const ITS_START_WAS_OFF_THE_BRANCH_AT_ITS_FIRST_WORK_TREE: &str = "
SELECT coalesce((
  SELECT json_extract(result, '$.start_taken_off') FROM effect
   WHERE unit = ?1 AND kind IN ('workspace', 'workspace_at_tip') AND result IS NOT NULL
   ORDER BY attempt, seq LIMIT 1), 0)";

impl Cx<'_> {
    pub(crate) fn dropped_under(
        &self,
        dir: &Path,
        head: &str,
        onto: &str,
    ) -> Result<Vec<String>, Error> {
        let git = self.git();
        let sql = self.store.sql()?;
        let mut tips = self.tips_the_branch_had(dir)?;
        let cut_from = sql
            .prepare(TIPS_ITS_WORK_TREES_WERE_CUT_FROM)?
            .query_map([self.unit.id.0], |row| row.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        tips.extend(cut_from);
        let start_taken_off: bool = sql.query_row(
            ITS_START_WAS_OFF_THE_BRANCH_AT_ITS_FIRST_WORK_TREE,
            [self.unit.id.0],
            |row| row.get(0),
        )?;
        let asked_for = self.unit.starts_from.as_deref().filter(|_| start_taken_off);
        let now = git.run(dir, &["rev-parse", &self.tracking()])?;
        let mut dropped = Vec::new();
        for tip in self.where_it_meets(dir, head, &tips, onto)? {
            let on_the_branch =
                is_ancestor(&git, dir, &tip, onto)? || is_ancestor(&git, dir, &tip, &now)?;
            if !on_the_branch && asked_for != Some(tip.as_str()) {
                dropped.push(tip);
            }
        }
        Ok(dropped)
    }

    fn where_it_meets(
        &self,
        dir: &Path,
        commit: &str,
        tips: &BTreeSet<String>,
        onto: &str,
    ) -> Result<Vec<String>, Error> {
        let git = self.git();
        let mut present = vec!["rev-list", "--no-walk", "--ignore-missing", onto];
        present.extend(tips.iter().map(String::as_str));
        let present = git.run(dir, &present)?;
        let mut shared = vec!["merge-base", "--all", commit];
        shared.extend(present.lines());
        let ran = git.ran(dir, &shared)?;
        if !matches!(ran.code, Some(0 | 1)) {
            return Err(failed(dir, &shared, &ran).into());
        }
        Ok(ran.stdout.lines().map(str::to_owned).collect())
    }

    pub(crate) fn taken_off_the_branch(
        &self,
        dir: &Path,
        start: &str,
        base: &str,
    ) -> Result<bool, Error> {
        let tips = self.tips_the_branch_had(dir)?;
        let taken_off = !is_ancestor(&self.git(), dir, start, base)?
            && self.where_it_meets(dir, start, &tips, base)? == [start];
        if taken_off {
            tracing::warn!(
                name: "workspace.start_taken_off",
                unit = self.unit.id.0,
                attempt = self.attempt,
                branch = self.repo.branch,
                start,
                base,
                "workspace.start_taken_off"
            );
        }
        Ok(taken_off)
    }

    fn tracking(&self) -> String {
        format!("refs/remotes/{}/{}", self.repo.remote, self.repo.branch)
    }

    fn tips_the_branch_had(&self, dir: &Path) -> Result<BTreeSet<String>, Error> {
        let git = self.git();
        let tracking = self.tracking();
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
        key: Option<&str>,
        from: &str,
        onto: &str,
        dropped: &[String],
    ) -> Result<Spliced, Error> {
        let git = self.git();
        for cut_from in dropped {
            tracing::warn!(
                name: "base.rewound",
                unit = self.unit.id.0,
                attempt = self.attempt,
                branch = self.repo.branch,
                cut_from,
                onto,
                "base.rewound"
            );
        }
        if key.is_none() && dropped.is_empty() {
            return Ok(match git.rebase(dir, onto)? {
                Some(tip) => Spliced::Onto {
                    tip,
                    claims_dropped: 0,
                },
                None => Spliced::Conflict,
            });
        }
        let spliced = splice(&git, dir, key, onto, dropped, from)?;
        if let Spliced::Onto { tip, .. } = &spliced
            && tip != from
        {
            git.run(dir, &["reset", "-q", "--hard", tip])?;
        }
        Ok(spliced)
    }
}
