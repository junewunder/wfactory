use lane::{REVIEW_STEP, Reviewed};
use rusqlite::{Connection, params};
use serde::Deserialize;
use tracker::GATE_BASE_STEP;
use wf::{Timestamp, UnitId};

const NO_VERDICT: &str = "the review of the gate pass gave no verdict";
const NEVER_REVIEWED: &str = "no review of the gate pass has ended";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GatePass {
    pub(crate) effect: i64,
    pub(crate) unit: UnitId,
    pub(crate) title: String,
    pub(crate) sent_back: Result<bool, &'static str>,
}

struct Step {
    effect: i64,
    unit: UnitId,
    attempt: i64,
    title: String,
    kind: String,
    commit: Option<String>,
    result: Option<String>,
    verdict: Option<String>,
    ended_at: Option<i64>,
}

#[derive(Deserialize)]
struct AtBase {
    base: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Gated {
    Passed,
    Failed,
    FailedAsTheBaseMay,
    NoVerdict,
}

struct GateRun {
    step: Step,
    gated: Gated,
    base_to_run: Option<String>,
    sent_back: Result<bool, &'static str>,
}

fn result_of<T: serde::de::DeserializeOwned>(step: &Step) -> Result<Option<T>, store::Error> {
    step.result
        .as_deref()
        .map(|result| {
            serde_json::from_str(result).map_err(|_| store::Error::Corrupt {
                table: "effect",
                id: step.effect,
                column: "result",
                value: result.to_owned(),
            })
        })
        .transpose()
}

impl GateRun {
    fn begun(step: Step) -> GateRun {
        GateRun {
            gated: match step.verdict.as_deref() {
                Some("pass") => Gated::Passed,
                Some("fail") => Gated::Failed,
                _ => Gated::NoVerdict,
            },
            base_to_run: None,
            sent_back: Err(NEVER_REVIEWED),
            step,
        }
    }

    fn holds(&self, step: &Step) -> bool {
        (self.step.unit, self.step.attempt) == (step.unit, step.attempt)
            && self.step.commit == step.commit
    }

    fn runs_at_its_base(&mut self, step: &Step) -> bool {
        (self.step.unit, self.step.attempt) == (step.unit, step.attempt)
            && self
                .base_to_run
                .take()
                .is_some_and(|base| step.commit.as_ref() == Some(&base))
    }

    fn compared(&mut self, step: &Step) -> Result<(), store::Error> {
        if self.gated == Gated::Failed {
            self.gated = Gated::FailedAsTheBaseMay;
            self.base_to_run = result_of::<AtBase>(step)?.map(|at| at.base);
        }
        Ok(())
    }

    fn reviewed(&mut self, step: &Step) -> Result<(), store::Error> {
        if self.gated == Gated::FailedAsTheBaseMay {
            self.gated = Gated::Passed;
        }
        self.sent_back = match result_of::<Reviewed>(step)? {
            Some(Reviewed::Pass { .. }) => Ok(false),
            Some(Reviewed::Fix { .. }) => Ok(true),
            Some(Reviewed::NoVerdict { .. }) => Err(NO_VERDICT),
            None => Err(NEVER_REVIEWED),
        };
        Ok(())
    }

    fn passed_since(self, since: Option<Timestamp>) -> Option<GatePass> {
        let ended_at = self.step.ended_at?;
        let recent = since.is_none_or(|since| ended_at >= since.as_millisecond());
        (self.gated == Gated::Passed && recent).then_some(GatePass {
            effect: self.step.effect,
            unit: self.step.unit,
            title: self.step.title,
            sent_back: self.sent_back,
        })
    }
}

fn steps(conn: &Connection, gate: &str) -> Result<Vec<Step>, store::Error> {
    Ok(conn
        .prepare(
            "SELECT effect.id, effect.unit, effect.attempt, unit.title, effect.kind,
               json_extract(effect.input, '$.commit'), effect.result, check_run.verdict,
               effect.ended_at
             FROM effect JOIN unit ON unit.id = effect.unit
               LEFT JOIN check_run ON check_run.effect = effect.id
             WHERE check_run.check_name = ?1
               OR (effect.kind = ?2 AND json_extract(effect.input, '$.check') = ?1)
               OR effect.kind = ?3
             ORDER BY effect.unit, effect.attempt, effect.seq",
        )?
        .query_map(params![gate, GATE_BASE_STEP, REVIEW_STEP], |row| {
            Ok(Step {
                effect: row.get(0)?,
                unit: UnitId(row.get(1)?),
                attempt: row.get(2)?,
                title: row.get(3)?,
                kind: row.get(4)?,
                commit: row.get(5)?,
                result: row.get(6)?,
                verdict: row.get(7)?,
                ended_at: row.get(8)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

pub(crate) fn gate_passes(
    conn: &Connection,
    gate: &str,
    since: Option<Timestamp>,
) -> Result<Vec<GatePass>, store::Error> {
    let mut runs: Vec<GateRun> = Vec::new();
    for step in steps(conn, gate)? {
        let last = runs.last_mut();
        match step.kind.as_str() {
            GATE_BASE_STEP => {
                if let Some(run) = last.filter(|run| run.holds(&step)) {
                    run.compared(&step)?;
                }
            }
            REVIEW_STEP => {
                if let Some(run) = last.filter(|run| run.holds(&step)) {
                    run.reviewed(&step)?;
                }
            }
            _ => {
                if !last.is_some_and(|run| run.runs_at_its_base(&step)) {
                    runs.push(GateRun::begun(step));
                }
            }
        }
    }
    Ok(runs
        .into_iter()
        .filter_map(|run| run.passed_since(since))
        .collect())
}
