use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use jobs::{FIRST_IN_LINE_POLL, JobId};
use lane::{
    CheckRunner, Clock, JobStart, OwnerScope, SessionScope, StartsLater, Stopwatch, Unanswered,
};
use os::{JobName, JobRunner};
use store::Store;

use crate::SystemClock;
use crate::panics::caught;
use crate::takeover::WaitedBefore;

const WAITS_LEAVE_WITHIN: Duration = Duration::from_millis(100);
const LOOKS_AT_A_START_EVERY: SignedDuration = SignedDuration::from_millis(50);
const A_START_UNDER_WAY_IS_HANDED_OVER_WITHIN: Duration = Duration::from_secs(2);
const LEFT_TO_THE_NEXT_SERVER: &str = "a newer wf build takes this session over and waits anew";
const ASKED_FOR_AGAIN: &str =
    "the job was asked for again inside another hold, or inside none, and waits on as asked now";

type Opens = dyn Fn() -> anyhow::Result<(Store, JobRunner)> + Send + Sync;

#[derive(Clone)]
pub struct RoomWaits(Arc<Shared>);

struct Shared {
    opens: Box<Opens>,
    heard: Mutex<Heard>,
    changed: Condvar,
}

#[derive(Default)]
struct Heard {
    over: Option<&'static str>,
    asked: Vec<Asked>,
    numbers: BTreeMap<(Option<i64>, String), u32>,
    threads: usize,
}

impl Heard {
    fn calls_off(&self, named: &Named, inside: Option<JobId>) -> Option<&'static str> {
        let asks_otherwise = |asked: &Asked| asked.named == *named && asked.inside != inside;
        self.over.or_else(|| {
            self.asked
                .iter()
                .any(asks_otherwise)
                .then_some(ASKED_FOR_AGAIN)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub of_step: Option<i64>,
    pub run: String,
}

#[derive(Debug, Clone)]
pub struct Asked {
    pub named: Named,
    job: String,
    target: Option<String>,
    pub inside: Option<JobId>,
    since: Timestamp,
    time_limit: SignedDuration,
    no_room: Option<String>,
    unit: Option<JobName>,
    is_remembered: bool,
    pub answer: Option<Result<JobStart, String>>,
}

impl Asked {
    pub fn stands(&self) -> Result<JobStart, String> {
        self.answer.clone().unwrap_or_else(|| {
            Ok(JobStart::StartsLater {
                name: self.named.run.clone(),
                no_room: self
                    .no_room
                    .clone()
                    .unwrap_or_else(|| String::from("it has not been told yet what it lacks")),
                since: self.since,
                time_limit: self.time_limit,
            })
        })
    }

    pub fn has_been_heard_of(&self) -> bool {
        self.answer.is_some() || self.no_room.is_some()
    }

    pub fn has_started(&self) -> Option<jobs::JobId> {
        self.answer.as_ref()?.as_ref().ok()?.job()
    }
}

pub enum StartsIn {
    TheTakenUnit(Box<SessionScope>),
    TheCheckout(Box<OwnerScope>),
}

impl StartsIn {
    pub fn step(&self) -> Option<i64> {
        match self {
            StartsIn::TheTakenUnit(scope) => Some(scope.effect),
            StartsIn::TheCheckout(_) => None,
        }
    }

    pub fn run(&self, job: &str, more: &[String]) -> Option<lane::Run> {
        let runs = match self {
            StartsIn::TheTakenUnit(scope) => &scope.ask.may_start,
            StartsIn::TheCheckout(scope) => &scope.may_start,
        };
        let run = runs.iter().find(|run| run.name == job)?;
        Some(run.with_args(more))
    }

    fn start(
        &self,
        runner: &mut CheckRunner<'_>,
        (job, more): (&str, &[String]),
        later: &StartsLater<'_>,
        unanswered: &mut Unanswered,
    ) -> Result<JobStart, lane::Error> {
        match self {
            StartsIn::TheTakenUnit(scope) => {
                scope.start_job_later(runner, job, more, later, unanswered)
            }
            StartsIn::TheCheckout(scope) => {
                scope.start_job_later(runner, job, more, later, unanswered)
            }
        }
    }
}

pub struct ToStart {
    pub starts_in: StartsIn,
    pub job: String,
    pub target: Option<String>,
    pub inside: Option<JobId>,
    pub more: Vec<String>,
    pub run: lane::Run,
    pub since: Timestamp,
    pub looked: Unanswered,
}

impl ToStart {
    pub fn named(&self) -> Named {
        Named {
            of_step: self.starts_in.step(),
            run: self.run.name.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunnerParts {
    pub state_dir: PathBuf,
    pub passed_env: BTreeMap<String, String>,
    pub memory_reserve: u64,
    pub slot_limits: std::collections::BTreeMap<String, u32>,
    pub machine_file: Option<PathBuf>,
    pub stop_timeout: Duration,
    pub poll: SignedDuration,
    pub room_poll: SignedDuration,
    pub prepare: Option<lane::Prepare>,
    pub max_attempts: u32,
}

impl RunnerParts {
    pub fn runner<'a>(
        &'a self,
        store: &'a mut Store,
        os: &'a dyn os::Os,
        clock: &'a dyn lane::Clock,
    ) -> CheckRunner<'a> {
        CheckRunner {
            store,
            inside_hold: None,
            os,
            clock,
            state_dir: &self.state_dir,
            passed_env: &self.passed_env,
            memory_reserve: self.memory_reserve,
            slot_limits: &self.slot_limits,
            machine_file: self.machine_file.as_deref(),
            stop_timeout: self.stop_timeout,
            poll: self.poll,
            room_poll: self.room_poll,
            prepare: self.prepare,
            max_attempts: self.max_attempts,
        }
    }
}

impl RoomWaits {
    pub fn in_threads_that_open(
        opens: impl Fn() -> anyhow::Result<(Store, JobRunner)> + Send + Sync + 'static,
    ) -> RoomWaits {
        RoomWaits(Arc::new(Shared {
            opens: Box::new(opens),
            heard: Mutex::default(),
            changed: Condvar::new(),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Heard> {
        self.0.heard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, named: &Named, change: impl FnOnce(&mut Asked)) {
        if let Some(asked) = self
            .lock()
            .asked
            .iter_mut()
            .find(|asked| asked.named == *named)
        {
            change(asked);
        }
        self.0.changed.notify_all();
    }

    pub fn of(&self, named: &Named) -> Option<Asked> {
        self.lock()
            .asked
            .iter()
            .find(|asked| asked.named == *named)
            .cloned()
    }

    pub fn called(&self, name: &str, step: Option<i64>) -> Vec<Asked> {
        let heard = self.lock();
        let here = heard
            .asked
            .iter()
            .filter(|asked| asked.named.of_step == step);
        let exactly: Vec<Asked> = here
            .clone()
            .filter(|asked| asked.named.run == name)
            .cloned()
            .collect();
        match exactly.is_empty() {
            true => here.filter(|asked| asked.job == name).cloned().collect(),
            false => exactly,
        }
    }

    pub fn waiting(&self) -> Vec<String> {
        self.lock()
            .asked
            .iter()
            .filter(|asked| asked.answer.is_none())
            .map(|asked| asked.named.run.clone())
            .collect()
    }

    pub fn still_waiting(&self) -> Vec<JobStart> {
        self.lock()
            .asked
            .iter()
            .filter(|asked| asked.answer.is_none())
            .filter_map(|asked| asked.stands().ok())
            .collect()
    }

    pub fn started_unremembered(&self) -> Vec<(String, jobs::JobId, JobName)> {
        self.lock()
            .asked
            .iter_mut()
            .filter(|asked| !asked.is_remembered && asked.named.of_step.is_none())
            .filter_map(|asked| {
                let started = (
                    asked.named.run.clone(),
                    asked.has_started()?,
                    asked.unit.clone()?,
                );
                asked.is_remembered = true;
                Some(started)
            })
            .collect()
    }

    pub fn wait_until(
        &self,
        clock: &dyn Clock,
        named: &Named,
        at_most: SignedDuration,
        done: impl Fn(&Asked) -> bool,
    ) -> Option<Asked> {
        let waited = Stopwatch::start(clock);
        loop {
            let is_over = self.lock().over.is_some();
            let asked = self.of(named);
            let left = at_most.saturating_sub(waited.elapsed(clock));
            if is_over
                || clock.is_called_off()
                || left <= SignedDuration::ZERO
                || asked.as_ref().is_none_or(&done)
            {
                return asked;
            }
            clock.sleep(left.min(LOOKS_AT_A_START_EVERY));
        }
    }

    pub fn goes_on_inside(&self, named: &Named, inside: Option<JobId>) -> bool {
        let mut heard = self.lock();
        let waiting = heard
            .asked
            .iter_mut()
            .find(|asked| asked.named == *named && asked.answer.is_none());
        let Some(asked) = waiting else {
            return false;
        };
        asked.inside = inside;
        asked.no_room = None;
        drop(heard);
        self.0.changed.notify_all();
        true
    }

    pub fn begin(&self, asks: ToStart, parts: RunnerParts) -> Result<(), String> {
        let named = asks.named();
        {
            let mut heard = self.lock();
            if let Some(over) = heard.over {
                return Err(over.to_owned());
            }
            heard.asked.retain(|asked| asked.named != named);
            heard.asked.push(Asked {
                named: named.clone(),
                job: asks.job.clone(),
                target: asks.target.clone(),
                inside: asks.inside,
                since: asks.since,
                time_limit: asks.run.time_limit,
                no_room: None,
                unit: None,
                is_remembered: false,
                answer: None,
            });
            heard.threads += 1;
        }
        let waits = self.clone();
        let span = tracing::Span::current();
        let begun = std::thread::Builder::new()
            .name(String::from("starts-a-job"))
            .spawn(move || {
                let _entered = span.enter();
                waits.start(&asks, &parts);
            });
        begun.map(|_| ()).map_err(|error| {
            let mut heard = self.lock();
            heard.threads -= 1;
            heard.asked.retain(|asked| asked.named != named);
            format!("cannot start the thread that waits for room: {error}")
        })
    }

    fn start(&self, asks: &ToStart, parts: &RunnerParts) {
        let (answer, unit) = caught(|| self.started(asks, parts)).unwrap_or_else(|panicked| {
            let why = format!("its start panicked at {}: {}", panicked.at, panicked.words);
            (Some(Err(why)), None)
        });
        let named = asks.named();
        let mut heard = self.lock();
        heard.threads -= 1;
        if let Some(asked) = heard.asked.iter_mut().find(|asked| asked.named == named) {
            asked.answer = answer;
            asked.unit = unit;
        }
        drop(heard);
        self.0.changed.notify_all();
    }

    fn started(
        &self,
        asks: &ToStart,
        parts: &RunnerParts,
    ) -> (Option<Result<JobStart, String>>, Option<JobName>) {
        let (mut store, os) = match (self.0.opens)() {
            Ok(opened) => opened,
            Err(error) => return (Some(Err(format!("{error:#}"))), None),
        };
        let named = asks.named();
        let mut looked = asks.looked.clone();
        let answer = loop {
            let inside = self.of(&named).and_then(|asked| asked.inside);
            let answer = self.started_inside(inside, asks, parts, (&mut store, &os), &mut looked);
            let has_a_job = matches!(&answer, Ok(started) if started.job().is_some());
            let called_off = self.lock().calls_off(&named, inside);
            if has_a_job || called_off != Some(ASKED_FOR_AGAIN) {
                break answer;
            }
        };
        let job = answer.as_ref().ok().and_then(JobStart::job);
        let goes_on_in_the_next_server =
            job.is_none() && (self.lock().over.is_some() || matches!(store.moved(), Ok(Some(_))));
        if goes_on_in_the_next_server {
            return (None, None);
        }
        let unit = job.and_then(|job| {
            let conn = store.sql().ok()?;
            Some(jobs::load_job(conn, job).ok()?.name)
        });
        (Some(answer), unit)
    }

    fn started_inside(
        &self,
        inside: Option<JobId>,
        asks: &ToStart,
        parts: &RunnerParts,
        (store, os): (&mut Store, &JobRunner),
        looked: &mut Unanswered,
    ) -> Result<JobStart, String> {
        let named = asks.named();
        let clock = UntilCalledOff {
            waits: self,
            named: &named,
            inside,
        };
        let mut runner = CheckRunner {
            inside_hold: inside,
            room_poll: parts.room_poll.min(FIRST_IN_LINE_POLL),
            ..parts.runner(store, &**os, &clock)
        };
        let later = StartsLater {
            asked_at: asks.since,
            numbered_after: &|last_run| self.next_number(&named, &asks.job, last_run),
            hears_no_room: &|no_room| {
                let no_room = no_room.to_string();
                self.change(&named, |asked| asked.no_room = Some(no_room));
            },
            withdrawn: &|| self.lock().calls_off(&named, inside).map(str::to_owned),
        };
        asks.starts_in
            .start(&mut runner, (&asks.job, &asks.more), &later, looked)
            .map_err(|error| error.to_string())
    }

    fn next_number(&self, named: &Named, job: &str, last_run: u32) -> u32 {
        let mut heard = self.lock();
        let given = heard
            .numbers
            .entry((named.of_step, job.to_owned()))
            .or_insert(0);
        *given = last_run.max(*given) + 1;
        *given
    }

    pub fn end(&self, why: &'static str) {
        self.end_within(why, WAITS_LEAVE_WITHIN);
    }

    fn end_within(&self, why: &'static str, within: Duration) {
        let mut heard = self.lock();
        heard.over.get_or_insert(why);
        self.0.changed.notify_all();
        let (heard, _) = self
            .0
            .changed
            .wait_timeout_while(heard, within, |heard| heard.threads > 0)
            .unwrap_or_else(PoisonError::into_inner);
        if heard.threads > 0 {
            tracing::info!(
                name: "mcp.starts_outlast_the_session",
                starts = heard.threads,
                "mcp.starts_outlast_the_session"
            );
        }
    }

    #[cfg(test)]
    pub fn has_no_start_under_way(&self) -> bool {
        self.lock().threads == 0
    }

    pub fn leave_to_the_next_server(&self) -> Vec<WaitedBefore> {
        self.end_within(
            LEFT_TO_THE_NEXT_SERVER,
            A_START_UNDER_WAY_IS_HANDED_OVER_WITHIN,
        );
        self.lock()
            .asked
            .iter()
            .filter(|asked| asked.answer.is_none())
            .map(|asked| WaitedBefore {
                job: asked.job.clone(),
                target: asked.target.clone(),
                inside: asked.inside.map(|hold| hold.0),
                of_step: asked.named.of_step,
                since: asked.since,
            })
            .collect()
    }
}

struct UntilCalledOff<'w> {
    waits: &'w RoomWaits,
    named: &'w Named,
    inside: Option<JobId>,
}

impl Clock for UntilCalledOff<'_> {
    fn now(&self) -> Timestamp {
        SystemClock.now()
    }

    fn awake(&self) -> SignedDuration {
        SystemClock.awake()
    }

    fn sleep(&self, duration: SignedDuration) {
        let shared = &self.waits.0;
        let _ = shared
            .changed
            .wait_timeout_while(self.waits.lock(), duration.unsigned_abs(), |heard| {
                heard.calls_off(self.named, self.inside).is_none()
            })
            .unwrap_or_else(PoisonError::into_inner);
    }

    fn is_called_off(&self) -> bool {
        self.waits
            .lock()
            .calls_off(self.named, self.inside)
            .is_some()
    }
}
