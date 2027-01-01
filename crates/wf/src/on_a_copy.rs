use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};

use anyhow::{Context, bail};
use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, Jobs, Policy, Request};
use lane::{Judged, SessionEnv, SessionStart, Transcript, Worker, WorkerChoice};
use machines::Machine;
use machines::job::State;
use os::JobRunner;

use crate::hand::Hand;
use crate::job::{
    Asking, JOBS_DIR, OWNER_ACTOR, ending_signals, interrupted_by, job_env, start_when_room,
};
use crate::job_run::{PATIENCE, POLL, first_run_need};

const PROMPT_FILE: &str = "prompt.txt";
const LEFT_BY_ITS_SESSION: &str = "the session on a copy that started it has ended";

#[derive(Clone)]
pub(crate) struct DefaultWorker {
    pub worker: Arc<dyn Worker + Send + Sync>,
    pub env: BTreeMap<String, String>,
    pub gets_tools: bool,
    pub uses_session_gh: bool,
}

pub struct OnACopy {
    worker: DefaultWorker,
    os: JobRunner,
    ended_by: Receiver<i32>,
}

#[derive(Debug, Clone, Copy)]
pub struct SessionOnACopy<'a> {
    pub prompt: &'a str,
    pub copy: &'a Path,
    pub state_dir: &'a Path,
    pub time_limit: SignedDuration,
}

#[derive(Debug, Clone, Copy)]
pub struct CheckOnACopy<'a> {
    pub command: &'a [String],
    pub copy: &'a Path,
    pub env: &'a [(String, String)],
    pub time_limit: SignedDuration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedOnACopy {
    pub job: JobId,
    pub output: PathBuf,
    pub judged: Judged,
}

struct Launch<'a> {
    command: Vec<String>,
    dir: &'a Path,
    env: BTreeMap<String, String>,
    time_limit: SignedDuration,
}

impl Hand<'_> {
    pub fn on_a_copy(&self, asked_by: &str) -> anyhow::Result<OnACopy> {
        let worker = self
            .default_worker
            .clone()
            .context("only a command of the factory can start its default worker")?;
        let os = jobs::job_runner()?;
        let no_manager = crate::up::no_manager_for_jobs(
            &*os,
            asked_by,
            "no session was started",
            "run the session as a job",
        );
        if let Some(refused) = no_manager {
            bail!(refused);
        }
        Ok(OnACopy {
            worker,
            os,
            ended_by: ending_signals()?,
        })
    }
}

impl OnACopy {
    pub fn session(
        &self,
        hand: &mut Hand<'_>,
        asked: &SessionOnACopy<'_>,
    ) -> anyhow::Result<EndedOnACopy> {
        let program = os::executable()?.to_string_lossy().into_owned();
        crate::install::have_claude_ask(&program, asked.copy)?;
        std::fs::create_dir_all(asked.state_dir)
            .with_context(|| format!("cannot create {}", asked.state_dir.display()))?;
        let prompt_file = asked.state_dir.join(PROMPT_FILE);
        let worker = &*self.worker.worker;
        let choice = WorkerChoice::default();
        let prompt = lane::prompt_for_worker(worker, &choice, asked.prompt.to_owned());
        std::fs::write(&prompt_file, &prompt)
            .with_context(|| format!("cannot write {}", prompt_file.display()))?;
        let submit = vec![program.clone(), String::from("submit")];
        let mut env = self.worker.env.clone();
        if self.worker.uses_session_gh {
            let path = crate::factory::path_with_session_gh(asked.state_dir, &program, &env)?;
            env.insert(String::from("PATH"), path);
        }
        let told = SessionEnv {
            submit_command: submit.clone(),
            may_run: Vec::new(),
            workspace: asked.copy.to_path_buf(),
            tools_command: (self.worker.gets_tools && worker.speaks_mcp())
                .then(|| vec![program, String::from("mcp")]),
            choice,
            session: SessionStart::Fresh {
                id: crate::uuid_v7(hand.now()).to_string(),
            },
        };
        let cannot = |why: String| anyhow::anyhow!("the worker cannot start here: {why}");
        worker.validate(&told).map_err(cannot)?;
        let command = worker.command(&prompt, &told).map_err(cannot)?;
        env.extend(
            [
                (
                    lane::WF_STATE_DIR,
                    asked.state_dir.to_string_lossy().into_owned(),
                ),
                (
                    lane::WF_PROMPT_FILE,
                    prompt_file.to_string_lossy().into_owned(),
                ),
                (lane::WF_SUBMIT, lane::shell_join(&submit)),
                (lane::WF_STARTED_OUTSIDE_A_UNIT, String::from("1")),
            ]
            .map(|(name, value)| (name.to_owned(), value)),
        );
        let launch = Launch {
            command,
            dir: asked.copy,
            env,
            time_limit: asked.time_limit,
        };
        let ran = self.ran_to_its_end(hand, launch);
        self.stop_the_jobs_left_in(asked.state_dir, hand.now())?;
        let mut ended = ran?;
        ended.judged = match ended.judged {
            Judged::Pass => why_it_was_cut_short(worker.read(&ended.output))
                .map_or(Judged::Pass, |why| Judged::NoVerdict { why }),
            Judged::Fail { why, .. } | Judged::NoVerdict { why } => Judged::NoVerdict { why },
        };
        Ok(ended)
    }

    pub fn check(
        &self,
        hand: &mut Hand<'_>,
        asked: &CheckOnACopy<'_>,
    ) -> anyhow::Result<EndedOnACopy> {
        let launch = Launch {
            command: asked.command.to_vec(),
            dir: asked.copy,
            env: job_env(asked.env),
            time_limit: asked.time_limit,
        };
        self.ran_to_its_end(hand, launch)
    }

    fn ran_to_its_end(
        &self,
        hand: &mut Hand<'_>,
        launch: Launch<'_>,
    ) -> anyhow::Result<EndedOnACopy> {
        let output_dir = hand.state_dir.join(JOBS_DIR);
        std::fs::create_dir_all(&output_dir)
            .with_context(|| format!("cannot create {}", output_dir.display()))?;
        let limit = launch.time_limit;
        let request = Request {
            command: launch.command,
            dir: launch.dir.to_path_buf(),
            env: launch.env,
            output_dir,
            memory_max: None,
            memory_needed: Some(first_run_need(&self.os.memory_total())),
            slots: Vec::new(),
            merge_check: false,
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: Some(limit),
            tag: None,
            sandbox: None,
        };
        let asking = Asking {
            patience: PATIENCE,
            poll: jobs::DEFAULT_ROOM_POLL,
            ended_by: &self.ended_by,
            before_each_try: &|| {},
        };
        let clock = hand.clock;
        let mut jobs = Jobs::new(hand.store, &*self.os)
            .with_own_tmpdir(lane::needs_own_tmpdir(&request))
            .with_policy(Policy {
                memory_reserve: hand.memory_reserve,
                slots: hand.slot_limits.clone(),
                machine_file: Some(jobs::machine_file()),
                ..Policy::default()
            });
        let job = match start_when_room(&mut jobs, &request, &asking, clock(), clock)? {
            Ok(job) => job,
            Err(signal) => bail!(interrupted_by(signal)),
        };
        let id = job.id;
        let job = match self.followed(&mut jobs, job, limit, clock) {
            Ok(job) => job,
            Err(error) => {
                jobs.stop(id, OWNER_ACTOR, &format!("{error:#}"), clock())?;
                return Err(error);
            }
        };
        let conn = jobs.store().sql()?;
        let judged = match (jobs::program_missing(conn, &job)?, &job.ending) {
            (Some(program), _) => Judged::NoVerdict {
                why: format!("the program {program} was not found"),
            },
            (None, None) => Judged::NoVerdict {
                why: String::from("no ending recorded"),
            },
            (None, Some(ending)) => {
                let timed_out = jobs::stopped_past_limit(conn, id)?.is_some();
                lane::verdict_of(ending, timed_out, limit)
            }
        };
        Ok(EndedOnACopy {
            job: id,
            output: job.spec.output,
            judged,
        })
    }

    fn followed(
        &self,
        jobs: &mut Jobs<'_>,
        mut job: Job,
        limit: SignedDuration,
        clock: &dyn Fn() -> Timestamp,
    ) -> anyhow::Result<Job> {
        let mut ended_by = None;
        while !job.state.is_final() {
            jobs.refuse_one_under_another_runner(&job)?;
            match self.ended_by.recv_timeout(POLL.unsigned_abs()) {
                Err(RecvTimeoutError::Timeout) => {}
                Ok(signal) => {
                    jobs.stop(job.id, OWNER_ACTOR, &interrupted_by(signal), clock())?;
                    ended_by = Some(signal);
                }
                Err(RecvTimeoutError::Disconnected) => {
                    bail!("the watch for signals that end this command stopped")
                }
            }
            let now = clock();
            job = jobs.observe(job.id, now)?;
            let goes_on = !job.state.is_final() && job.state != State::Stopping;
            if goes_on && jobs.ran_so_far(&job, now) > limit {
                let why = lane::session_past_its_limit(limit, limit);
                jobs.stop_past_limit(job.id, OWNER_ACTOR, &why, limit, now)?;
            }
        }
        match ended_by {
            Some(signal) => bail!(interrupted_by(signal)),
            None => Ok(job),
        }
    }

    fn stop_the_jobs_left_in(&self, state_dir: &Path, now: Timestamp) -> anyhow::Result<()> {
        if !state_dir.join(crate::DATABASE_FILE).exists() {
            return Ok(());
        }
        let mut store = crate::commands::open_store(state_dir, now)?;
        let mut jobs = Jobs::new(&mut store, &*self.os);
        for job in jobs.observe_all(now)? {
            if !job.state.is_final() {
                jobs.stop(job.id, OWNER_ACTOR, LEFT_BY_ITS_SESSION, now)?;
            }
        }
        Ok(())
    }
}

fn why_it_was_cut_short(transcript: Transcript) -> Option<String> {
    transcript
        .failure
        .or(transcript.limit_ended)
        .or(transcript.outage_ended)
        .or(transcript.sign_in_refused)
}
