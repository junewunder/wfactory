use std::path::Path;
use std::sync::Arc;

use rusqlite::params;
use serde::Serialize;
use tracker::{On, WAIT_STEP, WaitInput};

use crate::check::Check;
use crate::its_pull_request::is_of_a_pull_request;
use crate::pull_request::{PULL_REQUEST_FINDINGS_STEP, PrSaid};
use crate::session::Candidate;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub const RUN_AGAIN_STEP: &str = "pull_request_run_again";

#[derive(Clone)]
pub(crate) struct RunsAgain(Arc<ChoosesChecks>);

type ChoosesChecks = dyn Fn(&Path, &str, &[Check]) -> Vec<Check> + Send + Sync;

#[derive(Serialize)]
struct RunAgainInput<'a> {
    commit: &'a str,
}

impl Cx<'_> {
    pub fn run_again_what_failed(
        &mut self,
        choose: impl Fn(&Path, &str, &[Check]) -> Vec<Check> + Send + Sync + 'static,
    ) {
        self.runs_again = Some(RunsAgain(Arc::new(choose)));
    }

    pub fn with_what_failed(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        checks: &[Check],
    ) -> Result<Vec<Check>, Stop> {
        Ok(self
            .joined_by_what_failed(workspace, candidate, checks)?
            .unwrap_or_else(|| checks.to_vec()))
    }

    pub(crate) fn joined_by_what_failed(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        checks: &[Check],
    ) -> Result<Option<Vec<Check>>, Stop> {
        let Some(RunsAgain(choose)) = self.runs_again.clone() else {
            return Ok(None);
        };
        let Some(failure) = self.open_failure()? else {
            return Ok(None);
        };
        let went_on_without = self
            .next_step_kind()?
            .is_some_and(|kind| kind != RUN_AGAIN_STEP);
        if went_on_without {
            return Ok(None);
        }
        let commit = candidate.commit();
        let failed: Vec<Check> =
            self.step(RUN_AGAIN_STEP, &RunAgainInput { commit }, |cx, _| {
                let failed = choose(&workspace.path, &failure, checks);
                let names: Vec<&str> = failed.iter().map(Check::name).collect();
                tracing::info!(
                    name: "pull_request.runs_again_what_failed",
                    unit = cx.unit.id.0,
                    attempt = cx.attempt,
                    commit,
                    checks = names.join(", "),
                    "pull_request.runs_again_what_failed"
                );
                Ok(failed)
            })?;
        let mut joined = checks.to_vec();
        for check in failed {
            if !joined.contains(&check) {
                joined.push(check);
            }
        }
        Ok(Some(joined))
    }

    pub(crate) fn failure_to_show_again(&self) -> Result<Option<String>, Error> {
        match self.runs_again {
            Some(_) => self.open_failure(),
            None => Ok(None),
        }
    }

    fn open_failure(&self) -> Result<Option<String>, Error> {
        let steps: Vec<(i64, String, String, Option<String>)> = self
            .store
            .sql()?
            .prepare(
                "SELECT id, kind, input, result FROM effect
                 WHERE unit = ?1 AND (attempt < ?2 OR (attempt = ?2 AND seq < ?3))
                   AND kind IN (?4, ?5)
                 ORDER BY id DESC",
            )?
            .query_map(
                params![
                    self.unit.id.0,
                    self.attempt,
                    self.next_seq,
                    WAIT_STEP,
                    PULL_REQUEST_FINDINGS_STEP
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?
            .collect::<Result<_, _>>()?;
        let mut open = Vec::new();
        for (effect, kind, input, result) in steps {
            if kind == WAIT_STEP {
                if waits_on_a_pull_request(&input) {
                    break;
                }
                continue;
            }
            let Some(result) = result.filter(|_| found_failed_checks(&input)) else {
                continue;
            };
            let found: String = serde_json::from_str(&result).map_err(|_| Error::Corrupt {
                effect,
                column: "result",
                value: result.clone(),
            })?;
            if !found.is_empty() {
                open.push(found);
            }
        }
        open.reverse();
        Ok((!open.is_empty()).then(|| open.join("\n\n")))
    }
}

fn waits_on_a_pull_request(input: &str) -> bool {
    serde_json::from_str::<WaitInput>(input).is_ok_and(|input| {
        input
            .on
            .iter()
            .any(|on| matches!(on, On::Probe { name, .. } if is_of_a_pull_request(name)))
    })
}

fn found_failed_checks(input: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Found {
        said: PrSaid,
    }
    serde_json::from_str::<Found>(input).is_ok_and(|found| !found.said.failed_checks().is_empty())
}
