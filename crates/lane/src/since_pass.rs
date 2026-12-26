use std::collections::HashMap;

use jiff::Timestamp;
use jobs::{Job, JobId, Jobs, jobs_tagged_from};
use os::Os;
use serde::{Deserialize, Serialize};
use store::Store;
use tracker::{CheckVerdict, CommitTree, verdict_at_commit};

use crate::check::{Judged, RunCheck, verdict_of};
use crate::keeper::{STACK_GATE_TAG, commit_a_stack_gate_ran_at};
use crate::tests_ran::TestsRan;
use crate::tools::ended_job;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub(crate) const SINCE_PASS_STEP: &str = "since_pass";

#[derive(Serialize)]
struct SincePassInput<'a> {
    check: &'a str,
    command: &'a [String],
    stack_gate: Option<&'a [String]>,
    tip: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SincePass {
    pub passed: String,
    pub oldest_first: Vec<String>,
}

impl Cx<'_> {
    pub fn since_pass(
        &mut self,
        workspace: &Workspace,
        check: &RunCheck,
        stack_gate: Option<&RunCheck>,
    ) -> Result<Option<SincePass>, Stop> {
        let input = SincePassInput {
            check: &check.name,
            command: &check.command,
            stack_gate: stack_gate.map(|gate| gate.command.as_slice()),
            tip: &workspace.head,
        };
        self.step(SINCE_PASS_STEP, &input, |cx, _| {
            Ok(cx.first_parents_since_pass(input.tip, check, stack_gate)?)
        })
    }

    fn first_parents_since_pass(
        &mut self,
        tip: &str,
        check: &RunCheck,
        stack_gate: Option<&RunCheck>,
    ) -> Result<Option<SincePass>, Error> {
        let listed = self.git().run(
            &self.repo.root,
            &[
                "rev-list",
                "--first-parent",
                "--no-commit-header",
                "--format=%H %T",
                tip,
            ],
        )?;
        let stacks = match stack_gate {
            Some(gate) => self.latest_stack_verdicts(gate)?,
            None => HashMap::new(),
        };
        let mut newest_first = vec![tip.to_owned()];
        for (commit, tree) in listed
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(' '))
        {
            let at = CommitTree { commit, tree };
            let checked = verdict_at_commit(self.store.sql()?, &check.name, &check.command, at)?
                .map(|run| (run.at, run.verdict));
            let latest = [stacks.get(commit).copied(), checked]
                .into_iter()
                .flatten()
                .max_by_key(|(at, _)| *at);
            if latest.is_some_and(|(_, verdict)| verdict == CheckVerdict::Pass) {
                newest_first.reverse();
                return Ok(Some(SincePass {
                    passed: commit.to_owned(),
                    oldest_first: newest_first,
                }));
            }
            newest_first.push(commit.to_owned());
        }
        Ok(None)
    }

    fn latest_stack_verdicts(
        &mut self,
        gate: &RunCheck,
    ) -> Result<HashMap<String, (Timestamp, CheckVerdict)>, Error> {
        let mut latest: HashMap<String, (Timestamp, CheckVerdict)> = HashMap::new();
        for run in stack_gate_runs(self.store, self.os, gate)? {
            if latest
                .get(&run.commit)
                .is_none_or(|(before, _)| *before <= run.at)
            {
                latest.insert(run.commit, (run.at, run.verdict));
            }
        }
        Ok(latest)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackGateRun {
    pub job: JobId,
    pub command: Vec<String>,
    pub commit: String,
    pub at: Timestamp,
    pub verdict: CheckVerdict,
}

pub fn judged_stack_gates(store: &Store, checks: &[RunCheck]) -> Result<Vec<StackGateRun>, Error> {
    let gates = jobs_tagged_from(store.sql()?, STACK_GATE_TAG)?;
    judged_among(store, gates, checks)
}

pub(crate) fn stack_gate_runs(
    store: &mut Store,
    os: &dyn Os,
    gate: &RunCheck,
) -> Result<Vec<StackGateRun>, Error> {
    let mut gates = Jobs::new(store, os).tagged_from(STACK_GATE_TAG)?;
    gates.retain(|job| job.spec.command == gate.command);
    judged_among(store, gates, std::slice::from_ref(gate))
}

fn judged_among(
    store: &Store,
    gates: Vec<Job>,
    checks: &[RunCheck],
) -> Result<Vec<StackGateRun>, Error> {
    let mut runs = Vec::new();
    for job in gates {
        let Some(commit) = job.tag.as_deref().and_then(commit_a_stack_gate_ran_at) else {
            continue;
        };
        let Some(at) = job.ended_at else {
            continue;
        };
        let (ending, stopped_past_limit) = ended_job(&job, store)?;
        let time_limit = job.spec.time_limit.unwrap_or_default();
        let mut judged = verdict_of(&ending, stopped_past_limit, time_limit);
        let mut tests_ran = TestsRan::NotAsked;
        if let Some(check) = checks
            .iter()
            .find(|check| check.command == job.spec.command)
        {
            (judged, tests_ran) = check.judged_by_tests_ran(judged, &job.spec.output)?;
        }
        if tests_ran == TestsRan::NoLongerKnown {
            continue;
        }
        let verdict = match judged {
            Judged::Pass => CheckVerdict::Pass,
            Judged::Fail { .. } => CheckVerdict::Fail,
            Judged::NoVerdict { .. } => continue,
        };
        runs.push(StackGateRun {
            job: job.id,
            commit: commit.to_owned(),
            at,
            verdict,
            command: job.spec.command,
        });
    }
    Ok(runs)
}
