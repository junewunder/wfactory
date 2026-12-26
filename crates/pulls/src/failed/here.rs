use std::path::Path;

use lane::Gh;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use wf::Timestamp;

use crate::failed::rerun::EarlierRerun;
use crate::reading::Check;
use crate::text::one_line;

const OF_A_RUN: &str = "{id, run_attempt, status, html_url, run_started_at}";
const OF_A_JOB: &str =
    ".jobs[] | {id, name, run_attempt, status, conclusion, started_at, html_url}";
const FIRST_RERUN: u64 = 2;
const COMPLETED: &str = "completed";
const TIMED_OUT: &str = "TIMED_OUT";
const OF_A_PULL_REQUEST: &str = "/pull/";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Passed,
    Failed,
    Unfinished,
    NoResult,
}

impl Outcome {
    pub fn of(check: &Check) -> Outcome {
        match check {
            Check::StatusContext { state, .. } => match state.as_str() {
                "SUCCESS" => Outcome::Passed,
                "FAILURE" | "ERROR" => Outcome::Failed,
                _ => Outcome::Unfinished,
            },
            Check::CheckRun {
                status, conclusion, ..
            } => Outcome::of_a_run(status, conclusion.as_deref()),
        }
    }

    fn of_a_run(status: &str, conclusion: Option<&str>) -> Outcome {
        if !status.eq_ignore_ascii_case(COMPLETED) {
            return Outcome::Unfinished;
        }
        match conclusion.unwrap_or_default().to_ascii_uppercase().as_str() {
            "SUCCESS" => Outcome::Passed,
            "FAILURE" | TIMED_OUT | "STARTUP_FAILURE" => Outcome::Failed,
            _ => Outcome::NoResult,
        }
    }

    pub fn in_words(self) -> &'static str {
        match self {
            Outcome::Passed => "passed",
            Outcome::Failed => "failed",
            Outcome::Unfinished => "has not ended",
            Outcome::NoResult => "ended without a result",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionsJob {
    pub run: u64,
    pub job: u64,
}

impl ActionsJob {
    pub fn at(url: &str) -> Option<ActionsJob> {
        let (_, after) = url.split_once("/actions/runs/")?;
        let (run, job) = after.split_once("/job/")?;
        let job = job.split(['/', '?', '#']).next()?;
        Some(ActionsJob {
            run: run.parse().ok()?,
            job: job.parse().ok()?,
        })
    }

    pub fn of(check: &Check) -> Option<ActionsJob> {
        ActionsJob::at(check.url()?)
    }
}

#[derive(Clone, Copy)]
pub struct Links<'a> {
    pub pull_request_url: &'a str,
    pub texts_are_read: bool,
}

impl Links<'_> {
    pub fn to(self, check: &Check) -> Option<String> {
        if self.texts_are_read {
            return check.url().filter(|url| !url.is_empty()).map(one_line);
        }
        let ActionsJob { run, job } = ActionsJob::of(check)?;
        let (repository, _) = self.pull_request_url.rsplit_once(OF_A_PULL_REQUEST)?;
        Some(format!("{repository}/actions/runs/{run}/job/{job}"))
    }
}

fn is_timed_out(conclusion: Option<&str>) -> bool {
    conclusion.is_some_and(|conclusion| conclusion.eq_ignore_ascii_case(TIMED_OUT))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunHere {
    pub outcome: Outcome,
    pub at: Option<Timestamp>,
    pub url: Option<String>,
    #[serde(skip)]
    pub(crate) job: Option<ActionsJob>,
    #[serde(skip)]
    pub(crate) timed_out: bool,
    #[serde(skip)]
    attempt: u64,
}

impl RunHere {
    fn of(check: &Check, links: Links<'_>) -> RunHere {
        RunHere {
            outcome: Outcome::of(check),
            at: check.began().1.parse().ok(),
            url: links.to(check),
            job: ActionsJob::of(check),
            timed_out: is_timed_out(check.conclusion()),
            attempt: 1,
        }
    }

    fn is_of_the_same_attempt_as(&self, other: &RunHere) -> bool {
        match (self.job, other.job) {
            (Some(one), Some(other_job)) => {
                one.run == other_job.run && self.attempt == other.attempt
            }
            _ => false,
        }
    }
}

#[derive(Deserialize)]
struct Job {
    id: u64,
    name: String,
    run_attempt: u64,
    status: String,
    conclusion: Option<String>,
    started_at: Option<Timestamp>,
    html_url: Option<String>,
}

#[derive(Deserialize)]
pub struct WorkflowRun {
    pub id: u64,
    run_attempt: u64,
    status: Option<String>,
    pub html_url: String,
    run_started_at: Timestamp,
    #[serde(skip)]
    jobs_of_every_attempt: Vec<Job>,
}

impl WorkflowRun {
    fn was_started_again(&self) -> bool {
        self.run_attempt >= FIRST_RERUN
    }

    pub fn has_ended(&self) -> bool {
        self.status.as_deref() == Some(COMPLETED)
    }
}

fn each_of<T: DeserializeOwned>(gh: &Gh, root: &Path, args: &[&str]) -> anyhow::Result<Vec<T>> {
    let answer = gh.run(root, args)?;
    let read: Result<Vec<T>, _> = serde_json::Deserializer::from_str(&answer)
        .into_iter()
        .collect();
    read.map_err(|error| {
        anyhow::anyhow!(
            "GitHub's answer to {} makes no sense: {error}",
            args.join(" ")
        )
    })
}

pub struct OnThisCommit {
    pub runs: Vec<WorkflowRun>,
    pub earlier_rerun: Option<EarlierRerun>,
}

impl OnThisCommit {
    pub fn read(gh: &Gh, root: &Path, head: &str) -> anyhow::Result<OnThisCommit> {
        let listed = format!("repos/{{owner}}/{{repo}}/actions/runs?head_sha={head}&per_page=100");
        let each = format!(".workflow_runs[] | {OF_A_RUN}");
        let mut runs: Vec<WorkflowRun> =
            each_of(gh, root, &["api", "--paginate", &listed, "--jq", &each])?;
        let mut reruns = Vec::new();
        for run in runs.iter_mut().filter(|run| run.was_started_again()) {
            let of_run = format!("repos/{{owner}}/{{repo}}/actions/runs/{}", run.id);
            let jobs = format!("{of_run}/jobs?filter=all&per_page=100");
            run.jobs_of_every_attempt =
                each_of(gh, root, &["api", "--paginate", &jobs, "--jq", OF_A_JOB])?;
            let at = if run.run_attempt == FIRST_RERUN {
                run.run_started_at
            } else {
                let first = format!("{of_run}/attempts/{FIRST_RERUN}");
                gh.run(root, &["api", &first, "--jq", ".run_started_at"])?
                    .parse()?
            };
            reruns.push(EarlierRerun {
                at,
                url: Some(run.html_url.clone()),
            });
        }
        Ok(OnThisCommit {
            runs,
            earlier_rerun: reruns.into_iter().min_by_key(|rerun| rerun.at),
        })
    }

    pub fn history_of(
        known: Option<&OnThisCommit>,
        same: &[&Check],
        links: Links<'_>,
    ) -> Vec<RunHere> {
        let runs = known.map_or(&[][..], |known| known.runs.as_slice());
        let started_again = |job: ActionsJob| {
            runs.iter()
                .find(|run| run.id == job.run && run.was_started_again())
        };
        let mut history = Vec::new();
        let mut told_whole: Vec<u64> = Vec::new();
        for check in same {
            let seen = RunHere::of(check, links);
            let whole = seen.job.and_then(started_again);
            let attempts: Vec<RunHere> = whole
                .into_iter()
                .filter(|run| !told_whole.contains(&run.id))
                .flat_map(|run| attempts_at(run, check.name()))
                .collect();
            let is_told = seen.job.is_some_and(|job| told_whole.contains(&job.run));
            if attempts.is_empty() && !is_told {
                history.push(seen);
            } else {
                told_whole.extend(whole.map(|run| run.id));
                history.extend(attempts);
            }
        }
        history.sort_by_key(|run| (run.outcome == Outcome::Unfinished, run.at));
        history
    }
}

fn attempts_at(run: &WorkflowRun, name: &str) -> Vec<RunHere> {
    let jobs = run.jobs_of_every_attempt.iter();
    jobs.filter(|job| job.name == name)
        .map(|job| RunHere {
            outcome: Outcome::of_a_run(&job.status, job.conclusion.as_deref()),
            at: job.started_at,
            url: job.html_url.as_deref().map(one_line),
            job: Some(ActionsJob {
                run: run.id,
                job: job.id,
            }),
            timed_out: is_timed_out(job.conclusion.as_deref()),
            attempt: job.run_attempt,
        })
        .collect()
}

pub fn passed_and_failed(history: &[RunHere]) -> bool {
    let is_the_only_one_of_its_attempt = |run: &&RunHere| {
        let of_it = |other: &&RunHere| run.is_of_the_same_attempt_as(other);
        history.iter().filter(of_it).count() <= 1
    };
    let ended = |outcome: Outcome| {
        history
            .iter()
            .filter(is_the_only_one_of_its_attempt)
            .any(|run| run.outcome == outcome)
    };
    ended(Outcome::Passed) && ended(Outcome::Failed)
}
