use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::commit_title::later_title;
use crate::journal::read_journaled;
use crate::pull_request::PULL_REQUEST_FINDINGS_STEP;
use crate::review::{REVIEW_STEP, ReviewRecord, Reviewed};
use crate::reviewed_before::{FixRound, ReviewedCommit};
use crate::session::{SESSION_STEP, SaidRecord, SessionRecord};
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub const START_OVER_STEP: &str = "start_over";

const WORK_LEFT: &str = "Work left before a new try";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Try {
    pub reports: Vec<String>,
    pub fixes: Vec<FixRound>,
    pub asked_on_the_pull_request: Vec<String>,
    pub refused: Option<RefusedTry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedTry {
    pub attempt: u32,
    pub commit: String,
    pub why: String,
    pub put_back: bool,
}

#[derive(Serialize)]
struct StartOverInput<'a> {
    refused: &'a str,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct StartedOver {
    pub(crate) head: String,
}

struct Reported {
    commit: String,
    report: String,
}

type Step = (i64, u32, String, String, String, Option<String>);

impl Try {
    fn heard(&mut self, attempt: u32, commit: String, record: ReviewRecord) {
        match record.reviewed {
            Reviewed::Fix { findings } => {
                let round = FixRound {
                    attempt,
                    commit,
                    findings,
                };
                match self.fixes.last_mut() {
                    Some(first_answer)
                        if record.what_else.is_some()
                            && first_answer.attempt == round.attempt
                            && first_answer.commit == round.commit =>
                    {
                        *first_answer = round;
                    }
                    _ => self.fixes.push(round),
                }
            }
            Reviewed::AnotherApproach { why } => {
                self.refused = Some(RefusedTry {
                    attempt,
                    commit,
                    why,
                    put_back: false,
                });
            }
            Reviewed::Pass { .. } | Reviewed::NoVerdict { .. } => {}
        }
    }
}

impl Cx<'_> {
    pub fn tries(&self) -> Result<Vec<Try>, Stop> {
        Ok(self.tries_so_far()?)
    }

    pub(crate) fn fix_rounds(&self) -> Result<Vec<FixRound>, Error> {
        Ok(self
            .tries_so_far()?
            .pop()
            .map(|now| now.fixes)
            .unwrap_or_default())
    }

    fn tries_so_far(&self) -> Result<Vec<Try>, Error> {
        let steps: Vec<Step> = self
            .store
            .sql()?
            .prepare(
                "SELECT id, attempt, kind, input, result, build FROM effect
                 WHERE unit = ?1 AND kind IN (?2, ?3, ?4, ?5) AND result IS NOT NULL
                   AND (attempt < ?6 OR (attempt = ?6 AND seq < ?7))
                 ORDER BY attempt, seq",
            )?
            .query_map(
                params![
                    self.unit.id.0,
                    SESSION_STEP,
                    REVIEW_STEP,
                    START_OVER_STEP,
                    PULL_REQUEST_FINDINGS_STEP,
                    self.attempt,
                    self.next_seq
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
            )?
            .collect::<Result<_, _>>()?;
        let this = &self.settings.build;
        let mut earlier: Vec<Try> = Vec::new();
        let mut now = Try::default();
        let mut unreviewed: Option<Reported> = None;
        for (effect, attempt, kind, input, result, began_by) in steps {
            let began_by = began_by.as_deref();
            match kind.as_str() {
                SESSION_STEP => {
                    let record: Option<SessionRecord> =
                        read_journaled(effect, "result", &result, began_by, this)?;
                    if let Some(SaidRecord::Done { commit, report }) =
                        record.map(|record| record.said)
                    {
                        unreviewed = Some(Reported { commit, report });
                    }
                }
                REVIEW_STEP => {
                    let record: Option<ReviewRecord> =
                        read_journaled(effect, "result", &result, began_by, this)?;
                    let step: Option<ReviewedCommit> =
                        read_journaled(effect, "input", &input, began_by, this)?;
                    let (Some(record), Some(ReviewedCommit { commit })) = (record, step) else {
                        continue;
                    };
                    now.reports.extend(
                        unreviewed
                            .take_if(|made| made.commit == commit)
                            .map(|made| made.report),
                    );
                    now.heard(attempt, commit, record);
                    if now.refused.is_some() {
                        earlier.push(std::mem::take(&mut now));
                    }
                }
                PULL_REQUEST_FINDINGS_STEP => {
                    let asked: Option<String> =
                        read_journaled(effect, "result", &result, began_by, this)?;
                    let asked = asked.filter(|it| !now.asked_on_the_pull_request.contains(it));
                    now.asked_on_the_pull_request.extend(asked);
                }
                _ => {
                    if let Some(refused) = earlier.last_mut().and_then(|it| it.refused.as_mut()) {
                        refused.put_back = true;
                    }
                }
            }
        }
        earlier.push(now);
        Ok(earlier)
    }

    pub fn start_over(
        &mut self,
        workspace: &Workspace,
        refused: &RefusedTry,
    ) -> Result<Workspace, Stop> {
        let path = &workspace.path;
        let input = StartOverInput {
            refused: &refused.commit,
        };
        let StartedOver { head } = self.step(START_OVER_STEP, &input, |cx, in_flight| {
            let titled = |said| {
                later_title(cx.store, cx.unit.id, cx.attempt, Some(in_flight.seq), said)
            };
            let trees = cx.hold_tree_while_claimed()?;
            let git = cx.git();
            let left = format!("{}\n\n{WORK_LEFT}.", titled(WORK_LEFT)?);
            let commits = git.commits.for_left_work(cx.store, cx.unit.id, cx.attempt)?;
            git.with_commits(&commits).commit_all(path, &left).map_err(Error::from)?;
            let head = git.head(path).map_err(Error::from)?;
            let start = cx.own_changes_start(&workspace.base, &head)?;
            git.run(path, &["read-tree", "--reset", "-u", &start])
                .map_err(Error::from)?;
            let message = format!(
                "{}\n\nStart over from the base branch at {start}: a review asked for another approach. The earlier try is kept at {}.",
                titled("Start over from the base branch")?,
                refused.commit
            );
            git.commit_all(path, &message).map_err(Error::from)?;
            let head = git.head(path).map_err(Error::from)?;
            drop(trees);
            tracing::info!(
                name: "workspace.started_over",
                unit = cx.unit.id.0,
                attempt = cx.attempt,
                refused = refused.commit,
                start,
                head,
                "workspace.started_over"
            );
            Ok(StartedOver { head })
        })?;
        Ok(Workspace {
            head,
            ..workspace.clone()
        })
    }
}
