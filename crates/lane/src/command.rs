use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use jobs::Ended;
use serde::{Deserialize, Serialize};

use crate::check::{RunCheck, output_tail};
use crate::listed_targets::{more_in, with_more};
use crate::session::shell_join;
use crate::tools::past_its_limit;
use crate::wait::{Launch, Waited, run_ms};
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub(crate) const RUN_STEP: &str = "run";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub name: String,
    pub command: Vec<String>,
    pub time_limit: SignedDuration,
    pub memory_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_needed: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<String>,
}

impl Run {
    pub fn with_args(&self, more: &[String]) -> Run {
        let mut run = self.clone();
        if !more.is_empty() {
            run.name = format!("{} {}", self.name, shell_join(more));
            run.command = with_more(&self.command, more);
        }
        run
    }

    pub(crate) fn as_started(&self, command: &[String]) -> Run {
        self.with_args(&more_in(&self.command, command).unwrap_or_default())
    }
}

impl From<&RunCheck> for Run {
    fn from(check: &RunCheck) -> Run {
        Run {
            name: check.name.clone(),
            command: check.command.clone(),
            time_limit: check.time_limit,
            memory_max: check.memory_max,
            memory_needed: check.memory_needed,
            slots: check.slots.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ended", rename_all = "snake_case")]
pub enum HowItRan {
    Exited { code: i32 },
    TimedOut { limit: SignedDuration },
    Lost { why: String },
}

impl HowItRan {
    pub fn of(ended: &Ended, timed_out: bool, limit: SignedDuration) -> HowItRan {
        match ended {
            Ended::Exited { code } => HowItRan::Exited { code: *code },
            _ if timed_out => HowItRan::TimedOut { limit },
            other => HowItRan::Lost {
                why: other.to_string(),
            },
        }
    }

    pub fn succeeded(&self) -> bool {
        *self == HowItRan::Exited { code: 0 }
    }

    fn name(&self) -> &'static str {
        match self {
            HowItRan::Exited { .. } => "exited",
            HowItRan::TimedOut { .. } => "timed_out",
            HowItRan::Lost { .. } => "lost",
        }
    }
}

impl std::fmt::Display for HowItRan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HowItRan::Exited { code } => write!(f, "exit {code}"),
            HowItRan::TimedOut { limit } => f.write_str(&past_its_limit(*limit)),
            HowItRan::Lost { why } => write!(f, "lost: {why}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ran {
    pub name: String,
    pub how: HowItRan,
    pub output: PathBuf,
    pub ms: i64,
    pub job: i64,
}

impl Ran {
    pub fn succeeded(&self) -> bool {
        self.how.succeeded()
    }

    pub fn output_tail(&self) -> Result<String, Error> {
        output_tail(&self.output)
    }
}

impl Cx<'_> {
    pub fn run(&mut self, workspace: &Workspace, run: Run) -> Result<Ran, Stop> {
        self.run_leaving_out(workspace, run, &|_, _| SignedDuration::ZERO)
    }

    pub fn run_leaving_out(
        &mut self,
        workspace: &Workspace,
        run: Run,
        no_working_time: &dyn Fn(Timestamp, Timestamp) -> SignedDuration,
    ) -> Result<Ran, Stop> {
        self.step(RUN_STEP, &run, |cx, in_flight| {
            let github = cx.settings.gh.for_job(&run);
            let job = cx.run_job(in_flight.seq, workspace, &run, None, github.as_ref())?;
            let waited = cx.wait_leaving_out(job.id, run.time_limit, None, no_working_time)?;
            let ran = ran_of(&run, &waited);
            cx.log_ran(&ran);
            if let Some(gh) = github {
                gh.job_ended(&waited.job, waited.timed_out().then_some(run.time_limit))?;
            }
            Ok(ran)
        })
    }

    pub(crate) fn run_job(
        &mut self,
        seq: u32,
        workspace: &Workspace,
        run: &Run,
        time_limit: Option<SignedDuration>,
        github: Option<&crate::Gh>,
    ) -> Result<jobs::Job, Stop> {
        if let Some(job) = self.found_by_tag(seq)? {
            return Ok(job);
        }
        let mut command = run.command.clone();
        if github.is_some_and(|gh| gh.token_command.is_some()) && crate::issues::is_issue_step(run)
        {
            command.splice(..1, crate::github::job_launcher()?);
        }
        self.launch_within(
            seq,
            Launch {
                sandbox: None,
                command,
                dir: &workspace.path,
                env: self.whose_job(),
                memory_max: run.memory_max,
                memory_needed: run.memory_needed,
                slots: run.slots.clone(),
                merge_check: false,
            },
            time_limit,
            github,
            None,
        )
    }

    fn log_ran(&self, ran: &Ran) {
        tracing::info!(
            name: "run.step_ended",
            unit = self.unit.id.0,
            attempt = self.attempt,
            run = ran.name,
            ended = ran.how.name(),
            how = %ran.how,
            job = ran.job,
            run_ms = ran.ms,
            "run.step_ended"
        );
    }
}

fn ran_of(run: &Run, waited: &Waited) -> Ran {
    let ended = waited.job.ending.as_ref().map_or_else(
        || Ended::Lost {
            why: String::from("no ending recorded"),
        },
        |ending| ending.ended.clone(),
    );
    Ran {
        name: run.name.clone(),
        how: HowItRan::of(&ended, waited.timed_out(), run.time_limit),
        output: waited.job.spec.output.clone(),
        ms: run_ms(&waited.job),
        job: waited.job.id.0,
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;
    use jobs::Ended;

    use super::{HowItRan, Run};

    #[test]
    fn every_ending_says_how_it_ran() {
        let limit = SignedDuration::from_mins(5);
        let lost = |why: &str| HowItRan::Lost {
            why: why.to_owned(),
        };
        let table = [
            (
                Ended::Exited { code: 0 },
                false,
                HowItRan::Exited { code: 0 },
            ),
            (
                Ended::Exited { code: 3 },
                false,
                HowItRan::Exited { code: 3 },
            ),
            (
                Ended::Exited { code: 0 },
                true,
                HowItRan::Exited { code: 0 },
            ),
            (Ended::Stopped, true, HowItRan::TimedOut { limit }),
            (
                Ended::Signaled { signal: 9 },
                true,
                HowItRan::TimedOut { limit },
            ),
            (Ended::Stopped, false, lost("stopped")),
            (Ended::OutOfMemory, false, lost("out of memory")),
            (
                Ended::Lost {
                    why: String::from("vanished"),
                },
                false,
                lost("lost: vanished"),
            ),
        ];
        for (ended, timed_out, expected) in table {
            assert_eq!(
                HowItRan::of(&ended, timed_out, limit),
                expected,
                "{ended} timed out {timed_out}"
            );
        }
    }

    #[test]
    fn a_run_given_more_arguments_is_named_by_them_and_found_again_by_its_command() {
        let test = Run {
            name: String::from("test"),
            command: ["cargo", "test"].map(String::from).into(),
            time_limit: SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        };
        assert_eq!(test.with_args(&[]), test);
        let one = test.with_args(&["-p", "lane"].map(String::from));
        assert_eq!(one.name, "test -p lane");
        assert_eq!(one.command, ["cargo", "test", "-p", "lane"]);
        assert_eq!(test.as_started(&one.command), one);
        assert_eq!(test.as_started(&test.command), test);
        assert_eq!(test.as_started(&["make"].map(String::from)), test);
        let in_a_place = Run {
            command: ["make", "{target}", "-v"].map(String::from).into(),
            ..test
        };
        let one = in_a_place.with_args(&[String::from("a b")]);
        assert_eq!(one.name, "test 'a b'");
        assert_eq!(one.command, ["make", "a b", "-v"]);
        assert_eq!(in_a_place.as_started(&one.command), one);
    }

    #[test]
    fn a_run_is_journaled_by_what_it_runs() {
        let run = Run {
            name: String::from("publish"),
            command: vec![String::from("./publish.sh")],
            time_limit: SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        };
        assert_eq!(
            serde_json::to_string(&run).unwrap_or_default(),
            r#"{"name":"publish","command":["./publish.sh"],"time_limit":"PT5M","memory_max":null}"#,
            "{}",
            crate::journal::INPUT_PINNED
        );
    }
}
