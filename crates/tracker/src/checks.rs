use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::Timestamp;
use rusqlite::OptionalExtension;
use serde::Serialize;

use crate::{Error, Tracker, UnitId};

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
    pub unit: UnitId,
    pub attempt: u32,
    pub at: Timestamp,
}

impl Tracker<'_> {
    pub fn verdict_at(
        &self,
        check: &str,
        command: &[String],
        commit: &str,
    ) -> Result<Option<CheckVerdict>, Error> {
        let command = serde_json::Value::from(command.to_vec()).to_string();
        let found: Option<(i64, String)> = self
            .store
            .sql()?
            .query_row(
                "SELECT check_run.effect, check_run.verdict FROM check_run JOIN effect ON effect.id = check_run.effect
                 WHERE check_run.check_name = ?1 AND check_run.commit_id = ?3
                   AND check_run.verdict IN ('pass', 'fail')
                   AND json_extract(effect.input, '$.command') = json(?2)
                 ORDER BY check_run.ended_at DESC, check_run.effect DESC LIMIT 1",
                rusqlite::params![check, command, commit],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        found.map(verdict_of_row).transpose()
    }

    pub fn verdict_under(&self, key: &str) -> Result<Option<CheckVerdict>, Error> {
        let found: Option<(i64, String)> = self
            .store
            .sql()?
            .query_row(
                "SELECT effect, verdict FROM check_run
                 WHERE key = ?1 AND verdict IN ('pass', 'fail')
                 ORDER BY ended_at DESC, effect DESC LIMIT 1",
                rusqlite::params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        found.map(verdict_of_row).transpose()
    }

    pub fn latest_checks<'c>(
        &self,
        newest_first: impl IntoIterator<Item = &'c str>,
    ) -> Result<Vec<LatestCheck>, Error> {
        let mut statement = self.store.sql()?.prepare(
            "SELECT effect, check_name, commit_id, tree_id, verdict, unit, attempt, ended_at FROM check_run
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
            let (effect, check, commit, tree, verdict, unit, attempt, ended_at) = row?;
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
                    unit: UnitId(unit),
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

fn verdict_of_row((effect, verdict): (i64, String)) -> Result<CheckVerdict, Error> {
    match verdict.as_str() {
        "pass" => Ok(CheckVerdict::Pass),
        "fail" => Ok(CheckVerdict::Fail),
        _ => Err(Error::CorruptCheckRun {
            effect,
            column: "verdict",
            value: verdict,
        }),
    }
}
