use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension};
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
    pub verdict: Option<CheckVerdict>,
    pub commit: String,
    pub tree: Option<String>,
    pub holds_at: String,
    pub commits_back: u32,
    pub unit: UnitId,
    pub attempt: u32,
    pub at: Timestamp,
    pub no_verdict_since: Option<NoVerdictRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoVerdictRun {
    pub commit: String,
    pub tree: Option<String>,
    pub holds_at: String,
    pub commits_back: u32,
    pub unit: UnitId,
    pub attempt: u32,
    pub at: Timestamp,
}

impl From<LatestCheck> for NoVerdictRun {
    fn from(run: LatestCheck) -> NoVerdictRun {
        NoVerdictRun {
            commit: run.commit,
            tree: run.tree,
            holds_at: run.holds_at,
            commits_back: run.commits_back,
            unit: run.unit,
            attempt: run.attempt,
            at: run.at,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitTree<'c> {
    pub commit: &'c str,
    pub tree: &'c str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnTree<'t> {
    pub tree: &'t str,
    pub files: Option<&'t str>,
}

impl OnTree<'_> {
    pub fn in_any_checkout(tree: &str) -> OnTree<'_> {
        OnTree { tree, files: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerdictRun {
    pub effect: i64,
    pub verdict: CheckVerdict,
    pub unit: UnitId,
    pub job: Option<i64>,
    pub at: Timestamp,
    pub failures: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOnTree {
    pub effect: i64,
    pub unit: UnitId,
    pub tree: String,
    pub files: Option<String>,
    pub verdict: Option<CheckVerdict>,
    pub why: Option<String>,
    pub job: Option<i64>,
    pub at: Timestamp,
    pub failures: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunUnderKey {
    pub key: String,
    pub verdict: CheckVerdict,
    pub job: Option<i64>,
    pub at: Timestamp,
}

#[derive(Clone, PartialEq, Eq)]
struct RanAs {
    command: Option<String>,
    keyed: bool,
}

impl RanAs {
    fn counts_on_its_tree(&self) -> bool {
        self.command.is_some() && !self.keyed
    }
}

const NO_VERDICT: &str = "no_verdict";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Counted {
    ReusesToo,
    RunsAlone,
    FailedRunsAlone,
}

impl Counted {
    fn ended_at(self) -> &'static str {
        match self {
            Counted::ReusesToo => "check_run.ended_at",
            Counted::RunsAlone | Counted::FailedRunsAlone => {
                "COALESCE((SELECT ended_at FROM job WHERE id = json_extract(effect.result, '$.job')), check_run.ended_at)"
            }
        }
    }

    fn admits(self) -> &'static str {
        match self {
            Counted::ReusesToo => "TRUE",
            Counted::RunsAlone => {
                "check_run.reused_from IS NULL AND check_run.reused_session_run IS NULL"
            }
            Counted::FailedRunsAlone => "check_run.verdict = 'fail'",
        }
    }
}

const IS_KEYED: &str =
    "(check_run.key IS NOT NULL OR json_extract(effect.input, '$.reads') IS NOT NULL)";

type VerdictRow = (i64, String, i64, Option<i64>, i64, Option<String>);

pub fn verdict_at_commit(
    conn: &Connection,
    check: &str,
    command: &[String],
    at: CommitTree<'_>,
) -> Result<Option<VerdictRun>, Error> {
    let at = (Some(at.commit), OnTree::in_any_checkout(at.tree));
    verdict_run(conn, check, command, at, None, Counted::ReusesToo)
}

fn verdict_run(
    conn: &Connection,
    check: &str,
    command: &[String],
    (commit, on): (Option<&str>, OnTree<'_>),
    judged: Option<UnitId>,
    counted: Counted,
) -> Result<Option<VerdictRun>, Error> {
    let (ended_at, admits) = (counted.ended_at(), counted.admits());
    let command = serde_json::Value::from(command.to_vec()).to_string();
    let found: Option<VerdictRow> = conn
        .query_row(
            &format!(
                "SELECT check_run.effect, check_run.verdict, check_run.unit,
                   COALESCE(json_extract(effect.result, '$.job'), check_run.reused_session_run),
                   {ended_at} AS run_ended_at, json_extract(effect.result, '$.failures')
                 FROM check_run JOIN effect ON effect.id = check_run.effect
                 WHERE check_run.check_name = ?1
                   AND (check_run.commit_id = ?3
                     OR (check_run.tree_id = ?4 AND NOT {IS_KEYED} AND check_run.unit IS NOT ?5))
                   AND check_run.verdict IN ('pass', 'fail')
                   AND json_extract(effect.input, '$.command') = json(?2)
                   AND {admits}
                   AND (?6 IS NULL OR json_extract(effect.result, '$.files') = ?6
                     OR (check_run.verdict = 'fail'
                       AND json_extract(effect.result, '$.files') IS NULL))
                 ORDER BY run_ended_at DESC, check_run.effect DESC LIMIT 1"
            ),
            rusqlite::params![
                check,
                command,
                commit,
                on.tree,
                judged.map(|unit| unit.0),
                on.files
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?;
    found
        .map(|(effect, verdict, unit, job, ended_at, failures)| {
            Ok(VerdictRun {
                effect,
                verdict: verdict_of_row((effect, verdict))?,
                unit: UnitId(unit),
                job,
                at: ended_at_of_row(effect, ended_at)?,
                failures: failures_of_row(effect, failures)?,
            })
        })
        .transpose()
}

fn ended_at_of_row(effect: i64, ended_at: i64) -> Result<Timestamp, Error> {
    Timestamp::from_millisecond(ended_at).map_err(|_| Error::CorruptCheckRun {
        effect,
        column: "ended_at",
        value: ended_at.to_string(),
    })
}

fn failures_of_row(effect: i64, failures: Option<String>) -> Result<Vec<String>, Error> {
    let Some(named) = failures else {
        return Ok(Vec::new());
    };
    serde_json::from_str(&named).map_err(|_| Error::CorruptCheckRun {
        effect,
        column: "failures",
        value: named,
    })
}

impl Tracker<'_> {
    pub fn verdict_at(
        &self,
        check: &str,
        command: &[String],
        at: CommitTree<'_>,
        judged: Option<UnitId>,
    ) -> Result<Option<CheckVerdict>, Error> {
        Ok(self
            .verdict_run(check, command, (Some(at.commit), at.tree), judged)?
            .map(|run| run.verdict))
    }

    pub fn verdict_step_at(
        &self,
        check: &str,
        command: &[String],
        at: CommitTree<'_>,
        judged: Option<UnitId>,
    ) -> Result<Option<i64>, Error> {
        Ok(self
            .verdict_run(check, command, (Some(at.commit), at.tree), judged)?
            .map(|run| run.effect))
    }

    pub fn verdict_on_tree(
        &self,
        check: &str,
        command: &[String],
        on: OnTree<'_>,
    ) -> Result<Option<VerdictRun>, Error> {
        self.run_on_tree(check, command, on, Counted::RunsAlone)
    }

    pub fn failure_on_tree(
        &self,
        check: &str,
        command: &[String],
        on: OnTree<'_>,
    ) -> Result<Option<VerdictRun>, Error> {
        self.run_on_tree(check, command, on, Counted::FailedRunsAlone)
    }

    fn run_on_tree(
        &self,
        check: &str,
        command: &[String],
        on: OnTree<'_>,
        counted: Counted,
    ) -> Result<Option<VerdictRun>, Error> {
        verdict_run(self.store.sql()?, check, command, (None, on), None, counted)
    }

    pub fn runs_on_trees(&self, check: &str, command: &[String]) -> Result<Vec<RunOnTree>, Error> {
        let (ended_at, admits) = (Counted::RunsAlone.ended_at(), Counted::RunsAlone.admits());
        let command = serde_json::Value::from(command.to_vec()).to_string();
        let mut statement = self.store.sql()?.prepare_cached(&format!(
            "SELECT check_run.effect, check_run.tree_id, check_run.verdict,
               json_extract(effect.result, '$.why'), json_extract(effect.result, '$.job'),
               {ended_at} AS run_ended_at, json_extract(effect.result, '$.failures'),
               json_extract(effect.result, '$.files'), check_run.unit
             FROM check_run JOIN effect ON effect.id = check_run.effect
             WHERE check_run.check_name = ?1
               AND json_extract(effect.input, '$.command') = json(?2)
               AND check_run.verdict IN ('pass', 'fail', '{NO_VERDICT}')
               AND check_run.tree_id IS NOT NULL AND NOT {IS_KEYED}
               AND {admits}
             ORDER BY run_ended_at DESC, check_run.effect DESC"
        ))?;
        let rows = statement.query_map(rusqlite::params![check, command], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, i64>(8)?,
            ))
        })?;
        rows.map(|row| {
            let (effect, tree, verdict, why, job, ended_at, failures, files, unit) = row?;
            Ok(RunOnTree {
                effect,
                unit: UnitId(unit),
                tree,
                files,
                verdict: match verdict.as_str() {
                    NO_VERDICT => None,
                    _ => Some(verdict_of_row((effect, verdict))?),
                },
                why,
                job,
                at: ended_at_of_row(effect, ended_at)?,
                failures: failures_of_row(effect, failures)?,
            })
        })
        .collect()
    }

    pub fn runs_under_keys(
        &self,
        check: &str,
        command: &[String],
    ) -> Result<Vec<RunUnderKey>, Error> {
        let (ended_at, admits) = (Counted::RunsAlone.ended_at(), Counted::RunsAlone.admits());
        let command = serde_json::Value::from(command.to_vec()).to_string();
        let mut statement = self.store.sql()?.prepare_cached(&format!(
            "SELECT check_run.effect, check_run.key, check_run.verdict,
               json_extract(effect.result, '$.job'), {ended_at} AS run_ended_at
             FROM check_run JOIN effect ON effect.id = check_run.effect
             WHERE check_run.check_name = ?1
               AND json_extract(effect.input, '$.command') = json(?2)
               AND check_run.verdict IN ('pass', 'fail')
               AND check_run.key IS NOT NULL
               AND {admits}
             ORDER BY run_ended_at DESC, check_run.effect DESC"
        ))?;
        let rows = statement.query_map(rusqlite::params![check, command], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })?;
        rows.map(|row| {
            let (effect, key, verdict, job, ended_at) = row?;
            Ok(RunUnderKey {
                key,
                verdict: verdict_of_row((effect, verdict))?,
                job,
                at: ended_at_of_row(effect, ended_at)?,
            })
        })
        .collect()
    }

    fn verdict_run(
        &self,
        check: &str,
        command: &[String],
        at: (Option<&str>, &str),
        judged: Option<UnitId>,
    ) -> Result<Option<VerdictRun>, Error> {
        verdict_run(
            self.store.sql()?,
            check,
            command,
            (at.0, OnTree::in_any_checkout(at.1)),
            judged,
            Counted::ReusesToo,
        )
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
        newest_first: impl IntoIterator<Item = CommitTree<'c>>,
    ) -> Result<Vec<LatestCheck>, Error> {
        let mut statement = self.store.sql()?.prepare_cached(&format!(
            "SELECT check_run.effect, check_run.check_name, check_run.commit_id, check_run.tree_id,
               check_run.verdict, check_run.unit, check_run.attempt, check_run.ended_at,
               json_extract(effect.input, '$.command'), {IS_KEYED}
             FROM check_run JOIN effect ON effect.id = check_run.effect
             WHERE check_run.verdict IN ('pass', 'fail', '{NO_VERDICT}')
               AND check_run.check_name IS NOT NULL
               AND check_run.commit_id IS NOT NULL
             ORDER BY check_run.ended_at DESC, check_run.effect DESC"
        ))?;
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
                RanAs {
                    command: row.get(8)?,
                    keyed: row.get(9)?,
                },
            ))
        })?;
        let mut latest_first: Vec<LatestCheck> = Vec::new();
        let mut on_commit: HashMap<String, Vec<usize>> = HashMap::new();
        let mut on_tree: HashMap<String, Vec<usize>> = HashMap::new();
        let mut last_run_as: HashMap<String, RanAs> = HashMap::new();
        let mut last_judged_as: HashMap<String, RanAs> = HashMap::new();
        for row in rows {
            let (effect, check, commit, tree, verdict, unit, attempt, ended_at, ran_as) = row?;
            let corrupt = |column: &'static str, value: String| Error::CorruptCheckRun {
                effect,
                column,
                value,
            };
            let verdict = match verdict.as_str() {
                NO_VERDICT => None,
                _ => Some(verdict_of_row((effect, verdict))?),
            };
            let attempt =
                u32::try_from(attempt).map_err(|_| corrupt("attempt", attempt.to_string()))?;
            let at = Timestamp::from_millisecond(ended_at)
                .map_err(|_| corrupt("ended_at", ended_at.to_string()))?;
            let run = latest_first.len();
            on_commit.entry(commit.clone()).or_default().push(run);
            let last_run = last_run_as
                .entry(check.clone())
                .or_insert_with(|| ran_as.clone());
            let last = match verdict {
                Some(_) => last_judged_as
                    .entry(check.clone())
                    .or_insert_with(|| ran_as.clone()),
                None => last_run,
            };
            if let Some(tree) = &tree
                && ran_as.counts_on_its_tree()
                && *last == ran_as
            {
                on_tree.entry(tree.clone()).or_default().push(run);
            }
            latest_first.push(LatestCheck {
                check,
                verdict,
                holds_at: commit.clone(),
                commit,
                tree,
                commits_back: 0,
                unit: UnitId(unit),
                attempt,
                at,
                no_verdict_since: None,
            });
        }
        let mut found: BTreeMap<String, LatestCheck> = BTreeMap::new();
        for (commits_back, at) in (0..).zip(newest_first) {
            let judged = found.values().filter(|run| run.verdict.is_some()).count();
            if found.len() == last_run_as.len() && judged == last_judged_as.len() {
                break;
            }
            let here: BTreeSet<usize> = [on_commit.get(at.commit), on_tree.get(at.tree)]
                .into_iter()
                .flatten()
                .flatten()
                .copied()
                .collect();
            for run in here.into_iter().filter_map(|run| latest_first.get(run)) {
                let no_verdict_since = match found.get(&run.check) {
                    None => None,
                    Some(newer) if newer.verdict.is_none() && run.verdict.is_some() => {
                        Some(NoVerdictRun::from(newer.clone()))
                    }
                    Some(_) => continue,
                };
                found.insert(
                    run.check.clone(),
                    LatestCheck {
                        holds_at: at.commit.to_owned(),
                        commits_back,
                        no_verdict_since,
                        ..run.clone()
                    },
                );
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
