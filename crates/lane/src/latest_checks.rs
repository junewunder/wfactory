use jiff::Timestamp;

use crate::pull_request::{CheckState, Standing};

impl CheckState {
    fn workflow(&self) -> &str {
        self.workflow_name.as_deref().unwrap_or_default()
    }

    fn is_a_run(&self) -> bool {
        self.state.is_none()
    }

    fn is_of_the_same_check_as(&self, other: &CheckState) -> bool {
        self.is_a_run()
            && other.is_a_run()
            && self.workflow() == other.workflow()
            && self.name == other.name
    }

    fn began(&self) -> Began {
        self.started_at
            .as_deref()
            .and_then(|started| started.parse().ok())
            .filter(|started| *started > Timestamp::UNIX_EPOCH)
            .map_or(Began::NotYet, Began::At)
    }

    pub(crate) fn named_with_what_it_waits_for(&self) -> String {
        let name = self.named();
        match self.standing() {
            Standing::Cancelled => {
                format!("{name} (its latest run was cancelled and has to be started again)")
            }
            Standing::NeedsApproval => {
                format!("{name} (its latest run waits until a person approves it)")
            }
            Standing::Pending | Standing::Passed | Standing::Skipped | Standing::Failed => name,
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Began {
    At(Timestamp),
    NotYet,
}

pub(crate) fn latest_of(checks: &[CheckState]) -> Vec<&CheckState> {
    let mut latest: Vec<&CheckState> = Vec::new();
    for check in checks {
        match latest
            .iter_mut()
            .find(|seen| seen.is_of_the_same_check_as(check))
        {
            Some(seen) if seen.began() <= check.began() => *seen = check,
            Some(_) => {}
            None => latest.push(check),
        }
    }
    latest
}

pub(crate) fn an_earlier_run_failed_or_was_held(
    checks: &[CheckState],
    latest: &CheckState,
) -> bool {
    checks.iter().any(|run| {
        run.is_of_the_same_check_as(latest)
            && matches!(run.standing(), Standing::Failed | Standing::NeedsApproval)
    })
}

pub(crate) fn holding_a_landing(checks: &[CheckState]) -> Vec<&CheckState> {
    let ended_badly = |check: &CheckState| {
        matches!(
            check.standing(),
            Standing::Failed | Standing::Cancelled | Standing::NeedsApproval
        )
    };
    let runs_again_after_a_bad_end = |latest: &CheckState| {
        latest.standing() == Standing::Pending
            && checks
                .iter()
                .any(|run| run.is_of_the_same_check_as(latest) && ended_badly(run))
    };
    latest_of(checks)
        .into_iter()
        .filter(|latest| ended_badly(latest) || runs_again_after_a_bad_end(latest))
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::{Value, json};

    use crate::Merges;
    use crate::pull_request::{FailedCheck, PrSaid, Viewed, not_yet, said_of_open};

    pub(crate) const HEAD: &str = "abc";
    pub(crate) const GATE: &str = "gate";
    const EARLY: &str = "2026-01-02T03:04:05Z";
    const LATE: &str = "2026-01-02T04:04:05Z";
    const NOT_STARTED: &str = "0001-01-01T00:00:00Z";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Expected {
        Lands,
        Fails,
        Waits(&'static str),
    }

    fn run_of(workflow: &str, started: &str, conclusion: &str) -> Value {
        json!({
            "__typename": "CheckRun", "name": "test", "workflowName": workflow,
            "startedAt": started, "conclusion": conclusion,
            "status": if conclusion.is_empty() { "QUEUED" } else { "COMPLETED" },
            "detailsUrl": format!("https://github.test/o/r/actions/runs/7/job/{conclusion}"),
        })
    }

    pub(crate) fn cases() -> Vec<(&'static str, Vec<Value>, Expected)> {
        let run = |started, conclusion| run_of("ci", started, conclusion);
        vec![
            (
                "cancelled, then passed",
                vec![run(EARLY, "CANCELLED"), run(LATE, "SUCCESS")],
                Expected::Lands,
            ),
            (
                "cancelled, then passed, listed the other way round",
                vec![run(LATE, "SUCCESS"), run(EARLY, "CANCELLED")],
                Expected::Lands,
            ),
            (
                "passed, then cancelled",
                vec![run(LATE, "CANCELLED"), run(EARLY, "SUCCESS")],
                Expected::Waits("test (its latest run was cancelled"),
            ),
            (
                "failed, then cancelled",
                vec![run(LATE, "CANCELLED"), run(EARLY, "FAILURE")],
                Expected::Waits("test (its latest run was cancelled"),
            ),
            (
                "failed, then passed",
                vec![run(LATE, "SUCCESS"), run(EARLY, "FAILURE")],
                Expected::Lands,
            ),
            (
                "passed, then failed",
                vec![run(LATE, "FAILURE"), run(EARLY, "SUCCESS")],
                Expected::Fails,
            ),
            (
                "failed, then queued again",
                vec![run(NOT_STARTED, ""), run(EARLY, "FAILURE")],
                Expected::Waits("have not passed yet: test"),
            ),
            (
                "waits for approval",
                vec![run(EARLY, "ACTION_REQUIRED")],
                Expected::Waits("test (its latest run waits until a person approves it)"),
            ),
            (
                "waited for approval, then passed",
                vec![run(EARLY, "ACTION_REQUIRED"), run(LATE, "SUCCESS")],
                Expected::Lands,
            ),
            (
                "one workflow's job failed and another's of the same name passed",
                vec![
                    run_of("ci", EARLY, "FAILURE"),
                    run_of("docs", LATE, "SUCCESS"),
                ],
                Expected::Fails,
            ),
        ]
    }

    pub(crate) fn listed(mut checks: Vec<Value>) -> Value {
        checks.push(json!({"__typename": "StatusContext", "context": GATE, "state": "SUCCESS", "startedAt": EARLY}));
        json!({
            "number": 1, "url": "https://github.test/o/r/pull/1", "title": "greet", "state": "OPEN",
            "isDraft": false, "isCrossRepository": false, "headRefName": format!("{}1", tracker::BRANCH_PREFIX),
            "headRefOid": HEAD, "mergeable": "MERGEABLE", "statusCheckRollup": checks,
        })
    }

    #[test]
    fn a_pull_request_merges_fails_or_waits_by_the_latest_run_of_each_workflows_job() {
        for (case, checks, expected) in cases() {
            let viewed: Viewed = serde_json::from_value(listed(checks)).unwrap();
            let said = said_of_open(&viewed, HEAD, Merges::Factory);
            match expected {
                Expected::Lands => assert_eq!(said, Some(PrSaid::ChecksPassed), "{case}"),
                Expected::Fails => assert_eq!(
                    said,
                    Some(PrSaid::ChecksFailed {
                        checks: vec![FailedCheck {
                            name: String::from("test"),
                            link: Some(String::from(
                                "https://github.test/o/r/actions/runs/7/job/FAILURE"
                            )),
                        }],
                        moved_base: None,
                    }),
                    "{case}"
                ),
                Expected::Waits(why) => {
                    assert_eq!(said, None, "{case}");
                    let shown = not_yet(&viewed, 1, Merges::Factory);
                    assert!(shown.contains(why), "{case}: {shown}");
                }
            }
        }
    }

    #[test]
    fn a_conflict_names_a_failed_check_only_when_its_latest_run_failed() {
        for (case, checks, expected) in cases() {
            let mut conflicting = listed(checks);
            conflicting["mergeable"] = json!("CONFLICTING");
            let viewed: Viewed = serde_json::from_value(conflicting).unwrap();
            let Some(PrSaid::Conflicts { failed }) = said_of_open(&viewed, HEAD, Merges::Factory)
            else {
                unreachable!("{case}");
            };
            assert_eq!(
                failed.len(),
                usize::from(expected == Expected::Fails),
                "{case}"
            );
        }
    }

    #[test]
    fn whoever_merges_the_wait_tells_a_cancelled_run_from_one_that_waits_for_approval() {
        for merges in [Merges::Factory, Merges::Project, Merges::StackLander] {
            for (conclusion, says) in [
                ("CANCELLED", "was cancelled"),
                ("ACTION_REQUIRED", "waits until a person approves it"),
            ] {
                let checks = vec![run_of("ci", EARLY, conclusion)];
                let viewed: Viewed = serde_json::from_value(listed(checks)).unwrap();
                let shown = not_yet(&viewed, 1, merges);
                assert!(shown.contains(says), "{merges:?}: {shown}");
            }
        }
    }
}
