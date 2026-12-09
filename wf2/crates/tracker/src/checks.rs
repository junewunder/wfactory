use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::Timestamp;
use serde::Serialize;

use crate::{Error, TaskId, Tracker};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckVerdict {
    Pass,
    Fail,
}

impl CheckVerdict {
    pub fn name(self) -> &'static str {
        match self {
            CheckVerdict::Pass => "pass",
            CheckVerdict::Fail => "fail",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LatestCheck {
    pub check: String,
    pub verdict: CheckVerdict,
    pub commit: String,
    pub tree: Option<String>,
    pub commits_back: u32,
    pub task: TaskId,
    pub attempt: u32,
    pub at: Timestamp,
}

impl Tracker<'_> {
    pub fn latest_checks<'c>(
        &self,
        newest_first: impl IntoIterator<Item = &'c str>,
    ) -> Result<Vec<LatestCheck>, Error> {
        let mut statement = self.store.sql().prepare(
            "SELECT effect, check_name, commit_id, tree_id, verdict, task, attempt, ended_at FROM check_run
             WHERE verdict IN ('pass', 'fail') AND check_name IS NOT NULL AND commit_id IS NOT NULL
             ORDER BY ended_at DESC, effect DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
            ))
        })?;
        let mut by_commit: HashMap<String, Vec<LatestCheck>> = HashMap::new();
        let mut names = BTreeSet::new();
        for row in rows {
            let (effect, check, commit, tree, verdict, task, attempt, ended_at) = row?;
            let corrupt = |column: &'static str, value: String| Error::CorruptCheckRun {
                effect,
                column,
                value,
            };
            let verdict = match verdict.as_str() {
                "pass" => CheckVerdict::Pass,
                "fail" => CheckVerdict::Fail,
                _ => return Err(corrupt("verdict", verdict)),
            };
            let attempt =
                u32::try_from(attempt).map_err(|_| corrupt("attempt", attempt.to_string()))?;
            let at = Timestamp::from_millisecond(ended_at)
                .map_err(|_| corrupt("ended_at", ended_at.to_string()))?;
            names.insert(check.clone());
            by_commit
                .entry(commit.clone())
                .or_default()
                .push(LatestCheck {
                    check,
                    verdict,
                    commit,
                    tree,
                    commits_back: 0,
                    task: TaskId(task),
                    attempt,
                    at,
                });
        }
        let mut found: BTreeMap<String, LatestCheck> = BTreeMap::new();
        for (commits_back, commit) in (0..).zip(newest_first) {
            if found.len() == names.len() {
                break;
            }
            let Some(runs) = by_commit.get(commit) else {
                continue;
            };
            for run in runs {
                if !found.contains_key(&run.check) {
                    found.insert(
                        run.check.clone(),
                        LatestCheck {
                            commits_back,
                            ..run.clone()
                        },
                    );
                }
            }
        }
        Ok(found.into_values().collect())
    }
}
