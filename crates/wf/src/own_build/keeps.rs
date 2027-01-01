use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use jiff::SignedDuration;
use jobs::{Jobs, MAX_ROOM_POLL, Policy, Request, WaitForRoom};
use lane::Clock;
use machines::own_build::Event;
use os::Os;
use store::Store;

use super::job::{COMMAND, TAG_ENV};
use super::needed::Needed;
use super::{Attempt, Held, KeepsCurrent, open_lock};
use crate::factory::SystemClock;
use crate::install::Install;

const ACTOR: &str = "own_build";
const TURN: &str = "turn";
const LOOKS_AGAIN_WHEN_PUT_OFF: SignedDuration = SignedDuration::from_secs(10);

pub struct Keeps {
    pub install: Install,
    pub main: PathBuf,
    pub state_dir: PathBuf,
    pub asked: KeepsCurrent,
    pub exe: String,
    pub env: BTreeMap<String, String>,
    pub memory_reserve: u64,
    pub slot_limits: std::collections::BTreeMap<String, u32>,
    pub machine_file: Option<PathBuf>,
    pub stop_timeout: Duration,
    pub room_poll: SignedDuration,
}

enum Next {
    Done,
    LookAgainIn(SignedDuration),
}

impl Keeps {
    pub fn begin(self, span: tracing::Span) {
        let begun = std::thread::Builder::new()
            .name(String::from("own-build"))
            .spawn(move || {
                let _entered = span.enter();
                if let Err(error) = self.until_a_build_is_no_longer_needed() {
                    not_kept_current(&format!("{error:#}"));
                }
            });
        if let Err(error) = begun {
            not_kept_current(&format!("cannot start its thread: {error}"));
        }
    }

    fn until_a_build_is_no_longer_needed(&self) -> anyhow::Result<()> {
        let turn = open_lock(&self.state_dir, TURN)?;
        turn.lock()?;
        let clock = SystemClock;
        let os = jobs::job_runner_picked_at_each_use()?;
        let mut store = crate::commands::open_store_reporting_moves(&self.state_dir, clock.now())?;
        let tag = format!("build-itself.{}", crate::uuid_v7(clock.now()).simple());
        let mut wait = WaitForRoom::new();
        let mut said = None;
        while let Next::LookAgainIn(pause) =
            self.look((&mut store, &*os), &clock, &tag, &mut wait, &mut said)?
        {
            clock.sleep(pause);
        }
        Ok(())
    }

    fn look(
        &self,
        (store, os): (&mut Store, &dyn Os),
        clock: &dyn Clock,
        tag: &str,
        wait: &mut WaitForRoom<'_>,
        said: &mut Option<String>,
    ) -> anyhow::Result<Next> {
        let mut jobs = Jobs::new(store, os).with_policy(Policy {
            memory_reserve: self.memory_reserve,
            slots: self.slot_limits.clone(),
            machine_file: self.machine_file.clone(),
            cpu_weight: Some(jobs::CPU_WEIGHT_THAT_GIVES_WAY),
            ..Policy::default()
        });
        let mut held = Held::take(&self.state_dir)?;
        held.hears_how_its_job_ended(&mut jobs, clock.now())?;
        let commit = match held.needs(&self.install, &self.main)? {
            Needed::Nothing => {
                wait.leave("no build is needed any more", clock.now());
                return Ok(Next::Done);
            }
            Needed::PutOff { why } => {
                if said.as_ref() != Some(&why) {
                    tracing::info!(name: "own_build.put_off", why, "own_build.put_off");
                    *said = Some(why);
                }
                return Ok(Next::LookAgainIn(LOOKS_AGAIN_WHEN_PUT_OFF));
            }
            Needed::Build { commit } => commit,
        };
        let request = self.request(tag);
        std::fs::create_dir_all(&request.output_dir)?;
        let job = match jobs.launch_or_wait(&request, ACTOR, wait, clock.now()) {
            Ok(job) => job,
            Err(jobs::Error::NoRoom(_)) => {
                return Ok(Next::LookAgainIn(
                    wait.asks_again_in(self.room_poll.min(MAX_ROOM_POLL)),
                ));
            }
            Err(error) => return Err(error.into()),
        };
        held.record.attempt = Some(Attempt {
            commit,
            tag: tag.to_owned(),
            job: job.id,
            output: job.spec.output,
            ended: None,
        });
        held.moves(
            Event::Start,
            "the main checkout's code is newer than its build",
        )?;
        Ok(Next::Done)
    }

    fn request(&self, tag: &str) -> Request {
        let mut env = self.env.clone();
        env.insert(String::from(TAG_ENV), tag.to_owned());
        Request {
            command: vec![
                self.exe.clone(),
                String::from("--state-dir"),
                self.state_dir.to_string_lossy().into_owned(),
                String::from(COMMAND),
            ],
            dir: self.main.clone(),
            env,
            output_dir: self.state_dir.join(lane::JOBS_DIR),
            memory_max: None,
            memory_needed: Some(self.asked.memory_needed),
            slots: Vec::new(),
            merge_check: false,
            stop_timeout: self.stop_timeout,
            time_limit: Some(self.asked.time_limit),
            tag: Some(tag.to_owned()),
            sandbox: None,
        }
    }
}

fn not_kept_current(why: &str) {
    tracing::warn!(name: "own_build.not_kept_current", why, "own_build.not_kept_current");
}
