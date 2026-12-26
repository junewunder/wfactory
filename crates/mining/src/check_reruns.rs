use std::collections::{BTreeMap, HashMap};

use anyhow::Context;
use jiff::SignedDuration;
use lane::CheckRunTag;
use serde::Serialize;
use serde_json::Value;

use crate::calls::StateLog;
use crate::friction::{Kind, MAX_EXAMPLES, name_of};

pub const CHECK_RERUN_UNCHANGED: &str = "check-rerun-unchanged";

const RUNS: &str = "
SELECT job.id, job.tag, job.launched_at, job.ended_at,
  tree.check_name, tree.command, tree.started_on, tree.passed_on IS NOT NULL,
  coalesce(json_extract(job.ending, '$.asleep_ms'), 0)
FROM state.job AS job LEFT JOIN state.session_check_tree AS tree ON tree.job = job.id
WHERE job.tag IS NOT NULL
ORDER BY job.id";

const TRIED: &str = "
SELECT json_extract(fields, '$.job'), json_extract(fields, '$.check'), json_extract(fields, '$.verdict')
FROM event
WHERE name = 'check.tried' AND json_extract(fields, '$.job') IS NOT NULL
ORDER BY id";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum After {
    Pass,
    Failure,
    NoVerdict,
}

impl After {
    const ALL: [After; 3] = [After::Pass, After::Failure, After::NoVerdict];

    fn human(self) -> &'static str {
        match self {
            After::Pass => "after a pass",
            After::Failure => "after a failure",
            After::NoVerdict => "after a run with no verdict",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckRerun {
    pub check: String,
    pub after: After,
    pub earlier_job: i64,
    pub job: i64,
    pub unit_title: Option<String>,
    pub unit: i64,
    pub attempt: u32,
    pub tree: String,
    pub took_ms: Option<i64>,
    #[serde(skip)]
    pub launched_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RerunTotal {
    pub after: After,
    pub reruns: usize,
    pub took_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunsNotJudged {
    pub check: Option<String>,
    pub runs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckReruns {
    pub name: String,
    pub runs_judged: usize,
    pub totals: Vec<RerunTotal>,
    pub reruns: Vec<CheckRerun>,
    pub not_judged: Vec<RunsNotJudged>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    PassedOnItsTree,
    PassedOffItsTree,
    Failed,
    Nothing,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SameRun {
    unit: i64,
    check: String,
    command: String,
    tree: String,
}

struct EndedRun {
    job: i64,
    ended_at_ms: i64,
    told: Told,
}

#[derive(Default)]
struct Tried {
    check: Option<String>,
    verdict: Option<String>,
}

impl Told {
    fn of(passed_on_its_tree: bool, tried: Option<&Tried>) -> Told {
        if passed_on_its_tree {
            return Told::PassedOnItsTree;
        }
        match tried.and_then(|tried| tried.verdict.as_deref()) {
            Some("pass") => Told::PassedOffItsTree,
            Some("fail") => Told::Failed,
            _ => Told::Nothing,
        }
    }
}

fn earlier_run(ended: &[EndedRun], launched_at_ms: i64) -> Option<(After, i64)> {
    ended
        .iter()
        .filter(|run| run.ended_at_ms <= launched_at_ms)
        .filter_map(|run| {
            let after = match run.told {
                Told::PassedOnItsTree => After::Pass,
                Told::Failed => After::Failure,
                Told::Nothing => After::NoVerdict,
                Told::PassedOffItsTree => return None,
            };
            Some((after, run))
        })
        .max_by_key(|(after, run)| (*after != After::NoVerdict, run.ended_at_ms, run.job))
        .map(|(after, run)| (after, run.job))
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(String::from)
}

impl StateLog {
    pub fn check_reruns(
        &self,
        since_micros: Option<i64>,
        unit_titles: &HashMap<i64, String>,
    ) -> anyhow::Result<CheckReruns> {
        let tried = self.tried_by_job()?;
        let mut ended: HashMap<SameRun, Vec<EndedRun>> = HashMap::new();
        let mut not_judged: BTreeMap<Option<String>, usize> = BTreeMap::new();
        let mut reruns = Vec::new();
        let mut runs_judged = 0;
        for row in self.reader.query(RUNS)?.rows {
            let [
                job,
                tag,
                launched_at,
                ended_at,
                check,
                command,
                tree,
                passed,
                asleep_ms,
            ] = row.as_slice()
            else {
                anyhow::bail!("the store gave a job with {} columns, not 9", row.len());
            };
            let Some(tag) = tag.as_str().and_then(CheckRunTag::parse) else {
                continue;
            };
            let job = job.as_i64().context("a job id is not an integer")?;
            let launched_at_ms = launched_at
                .as_i64()
                .with_context(|| format!("job {job} has no launch time"))?;
            let ended_at_ms = ended_at.as_i64();
            let asleep_ms = asleep_ms.as_i64().unwrap_or(0);
            let in_the_period = since_micros.is_none_or(|since| {
                ended_at_ms.is_none_or(|ended| ended.saturating_mul(1000) >= since)
            });
            let tried = tried.get(&job);
            let (Some(check), Some(command), Some(tree)) = (text(check), text(command), text(tree))
            else {
                if in_the_period {
                    let check = tried.and_then(|tried| tried.check.clone());
                    *not_judged.entry(check).or_default() += 1;
                }
                continue;
            };
            let same = SameRun {
                unit: tag.unit.0,
                check,
                command,
                tree,
            };
            let before = ended.entry(same.clone()).or_default();
            if in_the_period {
                runs_judged += 1;
                if let Some((after, earlier_job)) = earlier_run(before, launched_at_ms) {
                    reruns.push(CheckRerun {
                        check: same.check,
                        after,
                        earlier_job,
                        job,
                        unit_title: unit_titles.get(&same.unit).cloned(),
                        unit: same.unit,
                        attempt: tag.attempt,
                        tree: same.tree,
                        took_ms: ended_at_ms
                            .map(|ended| (ended - launched_at_ms - asleep_ms).max(0)),
                        launched_at_ms,
                    });
                }
            }
            if let Some(ended_at_ms) = ended_at_ms {
                before.push(EndedRun {
                    job,
                    ended_at_ms,
                    told: Told::of(passed.as_i64() == Some(1), tried),
                });
            }
        }
        Ok(CheckReruns::of(runs_judged, reruns, not_judged))
    }

    fn tried_by_job(&self) -> anyhow::Result<HashMap<i64, Tried>> {
        let mut by_job: HashMap<i64, Tried> = HashMap::new();
        for row in self.reader.query(TRIED)?.rows {
            if let [job, check, verdict] = row.as_slice()
                && let Some(job) = job.as_i64()
            {
                let tried = by_job.entry(job).or_default();
                tried.check = text(check).or(tried.check.take());
                if let Some(verdict @ ("pass" | "fail")) = verdict.as_str() {
                    tried.verdict = Some(verdict.to_owned());
                }
            }
        }
        Ok(by_job)
    }
}

impl CheckReruns {
    fn of(
        runs_judged: usize,
        reruns: Vec<CheckRerun>,
        not_judged: BTreeMap<Option<String>, usize>,
    ) -> CheckReruns {
        let totals = After::ALL
            .into_iter()
            .map(|after| {
                let of_these = || reruns.iter().filter(move |rerun| rerun.after == after);
                RerunTotal {
                    after,
                    reruns: of_these().count(),
                    took_ms: of_these().filter_map(|rerun| rerun.took_ms).sum(),
                }
            })
            .collect();
        CheckReruns {
            name: name_of(Kind::Detour, CHECK_RERUN_UNCHANGED),
            runs_judged,
            totals,
            reruns,
            not_judged: not_judged
                .into_iter()
                .map(|(check, runs)| RunsNotJudged { check, runs })
                .collect(),
        }
    }

    pub fn human(&self) -> String {
        self.with_at_most(usize::MAX)
    }

    pub(crate) fn in_the_list(&self) -> Option<String> {
        (self.runs_judged > 0 || !self.not_judged.is_empty())
            .then(|| self.with_at_most(MAX_EXAMPLES))
    }

    fn with_at_most(&self, shown: usize) -> String {
        let not_judged: usize = self.not_judged.iter().map(|not| not.runs).sum();
        let mut lines = vec![format!(
            "{}, checks run again on the tree they had run on: {} of {} runs judged, {not_judged} not judged",
            self.name,
            self.reruns.len(),
            self.runs_judged
        )];
        lines.extend(self.not_judged.iter().map(|not| {
            format!(
                "  not judged, no tree recorded: {}, {} runs",
                not.check
                    .as_deref()
                    .unwrap_or("a check the log does not name"),
                not.runs
            )
        }));
        for total in &self.totals {
            lines.push(format!(
                "  {}: {}, took {:#}",
                total.after.human(),
                total.reruns,
                in_seconds(total.took_ms)
            ));
            let of_these = || {
                self.reruns
                    .iter()
                    .filter(|rerun| rerun.after == total.after)
            };
            lines.extend(of_these().take(shown).map(CheckRerun::human));
            let left = total.reruns.saturating_sub(shown);
            if left > 0 {
                lines.push(format!(
                    "    and {left} more, which friction show {} lists",
                    self.name
                ));
            }
        }
        lines.join("\n")
    }
}

impl CheckRerun {
    fn human(&self) -> String {
        let took = self.took_ms.map_or_else(
            || String::from("still running"),
            |took| format!("took {:#}", in_seconds(took)),
        );
        format!(
            "    {}, {} (unit {}), attempt {}, job {} after job {}: {took}",
            self.check,
            self.unit_title.as_deref().unwrap_or("no unit in the store"),
            self.unit,
            self.attempt,
            self.job,
            self.earlier_job
        )
    }
}

fn in_seconds(ms: i64) -> SignedDuration {
    SignedDuration::from_secs(ms / 1000)
}
