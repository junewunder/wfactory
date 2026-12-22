use std::collections::BTreeSet;
use std::path::Path;

use crate::fence::{Spliced, splice};
use crate::git::failed;
use crate::pull_request::is_ancestor;
use crate::{Cx, Error};

const TIPS_ITS_WORK_TREES_WERE_CUT_FROM: &str = "
SELECT json_extract(result, '$.base') AS tip FROM effect
 WHERE unit = ?1 AND kind IN ('workspace', 'workspace_at_tip') AND tip IS NOT NULL
 ORDER BY attempt, seq";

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
        let asked_for = self.start_already_off_the_branch(dir, cut_from.first())?;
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
        let now = git.run(dir, &["rev-parse", &self.tracking()])?;
        let mut dropped = Vec::new();
        for tip in ran.stdout.lines() {
            let on_the_branch =
                is_ancestor(&git, dir, tip, onto)? || is_ancestor(&git, dir, tip, &now)?;
            if !on_the_branch && asked_for != Some(tip) {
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

    fn start_already_off_the_branch(
        &self,
        dir: &Path,
        first_cut_from: Option<&String>,
    ) -> Result<Option<&str>, Error> {
        let (Some(start), Some(base)) = (self.unit.starts_from.as_deref(), first_cut_from) else {
            return Ok(None);
        };
        let holds_it = ["merge-base", "--is-ancestor", start, base];
        let still_on = self.git().ran(dir, &holds_it)?.code == Some(0);
        Ok((!still_on).then_some(start))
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
