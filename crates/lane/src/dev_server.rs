mod everywhere;

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use jobs::{Ended, Job, JobId, Jobs, Request};
use machines::Machine;
use machines::job::State;
use os::Os;
use serde::{Serialize, Serializer};
use store::Store;

use crate::check::output_tail;
use crate::clock::{Clock, Stopwatch};
use crate::dev_ports::{
    AskedPort, DevServerPort, HeldPort, PortsWanted, addresses_in_words, kept_for,
};
use crate::server_readiness::{READY_WITHIN, Readiness, ReadyLooks, ReadyWhen};
use crate::session::WF_STATE_DIR;
use crate::tree_asked::{real, tree_mark};
use crate::{Error, JOBS_DIR, MAX_CHECK_WAIT};

pub use everywhere::{
    DevServerListed, HowItWent, RunningDevServer, StopAsked, WaitsForTheEnd, dev_server_of_tag,
};

pub const DEV_COMMAND: &str = "dev";
const LOOKS_FOR_THE_END_EVERY: SignedDuration = SignedDuration::from_millis(100);
const ENDS_AFTER_ITS_STOP_TIMEOUT_WITHIN: SignedDuration = SignedDuration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevServer {
    name: String,
    command: Vec<String>,
    memory_max: u64,
    ready_when: Option<ReadyWhen>,
    ready_within: Option<SignedDuration>,
    ports: Vec<AskedPort>,
}

impl DevServer {
    pub fn new(
        name: &str,
        command: impl IntoIterator<Item = impl Into<String>>,
        memory_max: u64,
    ) -> DevServer {
        DevServer {
            name: name.to_owned(),
            command: command.into_iter().map(Into::into).collect(),
            memory_max,
            ready_when: None,
            ready_within: None,
            ports: Vec::new(),
        }
    }

    #[must_use]
    pub fn ready_when(self, when: ReadyWhen) -> DevServer {
        DevServer {
            ready_when: Some(when),
            ..self
        }
    }

    #[must_use]
    pub fn ready_within(self, limit: SignedDuration) -> DevServer {
        DevServer {
            ready_within: Some(limit),
            ..self
        }
    }

    pub fn readiness(&self) -> Option<(&ReadyWhen, SignedDuration)> {
        let limit = self.ready_within.unwrap_or(READY_WITHIN);
        self.ready_when.as_ref().map(|when| (when, limit))
    }

    pub fn port(mut self, env: &str, from: RangeInclusive<u16>) -> DevServer {
        self.ports.push(AskedPort {
            env: env.to_owned(),
            from,
        });
        self
    }

    pub fn ports(&self) -> impl Iterator<Item = (&str, RangeInclusive<u16>)> {
        self.ports
            .iter()
            .map(|asked| (asked.env.as_str(), asked.from.clone()))
    }

    pub(crate) fn asked_ports(&self) -> &[AskedPort] {
        &self.ports
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn command(&self) -> &[String] {
        &self.command
    }

    pub fn memory_max(&self) -> u64 {
        self.memory_max
    }

    pub fn refused(&self) -> Option<String> {
        let name = &self.name;
        let is_plain = !name.is_empty()
            && !name.starts_with('-')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        if !is_plain {
            return Some(format!(
                "the dev server {name:?} needs a name of ASCII letters, digits, dashes and underscores that begins with no dash: rename it"
            ));
        }
        if self
            .command
            .first()
            .is_none_or(|program| program.trim().is_empty())
        {
            return Some(format!(
                "the dev server {name:?} has no command: give the program that serves and its arguments"
            ));
        }
        if self.memory_max == 0 {
            return Some(format!(
                "the dev server {name:?} has a memory cap of 0, so it could never run: give the most bytes it may use, such as 2 << 30"
            ));
        }
        if let Some(why) = self.ready_when.as_ref().and_then(ReadyWhen::refused) {
            return Some(format!("the dev server {name:?} {why}"));
        }
        self.wait_refused().or_else(|| self.ports_refused())
    }

    fn wait_refused(&self) -> Option<String> {
        let name = &self.name;
        let limit = self.ready_within?;
        if self.ready_when.is_none() {
            return Some(format!(
                "the dev server {name:?} has a time to be ready within and no way to tell that it is ready: say how with ready_when, or leave ready_within out"
            ));
        }
        (limit <= SignedDuration::ZERO || limit > MAX_CHECK_WAIT).then(|| {
            format!(
                "the dev server {name:?} is to be ready within {limit:#}: give a time above zero and up to {MAX_CHECK_WAIT:#}, the longest a session's call waits"
            )
        })
    }

    fn ports_refused(&self) -> Option<String> {
        let name = &self.name;
        self.ports.iter().enumerate().find_map(|(n, asked)| {
            asked
                .refused(&self.ports[..n])
                .map(|why| format!("the dev server {name:?} {why}"))
        })
    }
}

const TAGS_BEGIN_WITH: &str = "dev:";
const BEFORE_THE_RUN: &str = ".r";

fn tag_of_every_run(server: &str, checkout: &Path) -> String {
    format!(
        "{TAGS_BEGIN_WITH}{server}.{}{BEFORE_THE_RUN}",
        tree_mark(checkout)
    )
}

pub struct DevServers<'a> {
    pub named: &'a [DevServer],
    pub checkout: &'a Path,
    pub store: &'a mut Store,
    pub os: &'a dyn Os,
    pub clock: &'a dyn Clock,
    pub state_dir: &'a Path,
    pub env: &'a BTreeMap<String, String>,
    pub stop_timeout: Duration,
    pub actor: &'a str,
}

struct Latest {
    run: u64,
    job: Job,
}

fn is_up(job: &Job) -> bool {
    !job.state.is_final() && job.state != State::Stopping
}

impl DevServers<'_> {
    pub fn start(&mut self, name: &str, held: HeldPort) -> Result<StartedDevServer, Error> {
        let server = self.called(name)?.clone();
        let checkout = real(self.checkout);
        let _entered = self.span("start", name, &checkout).entered();
        let (job, already_running) = self.running(&server, held)?;
        let waited = Stopwatch::start(self.clock);
        let (job, readiness) = self.once_ready(&server, job, &waited)?;
        Ok(StartedDevServer {
            already_running,
            waited_ms: i64::try_from(waited.elapsed(self.clock).as_millis()).unwrap_or(i64::MAX),
            now: self.now(&server, &checkout, Some((job, readiness)))?,
        })
    }

    fn running(&mut self, server: &DevServer, held: HeldPort) -> Result<(Job, bool), Error> {
        let name = server.name();
        let every_run = tag_of_every_run(name, self.checkout);
        loop {
            let next = match self.latest(&every_run)? {
                None => 1,
                Some(Latest { job, .. }) if is_up(&job) => {
                    self.jobs().refuse_one_under_another_runner(&job)?;
                    return Ok((job, true));
                }
                Some(Latest { run, job }) => {
                    let job = self.once_ended(job)?;
                    if !job.state.is_final() {
                        return Err(Error::DevServerStillStops {
                            name: name.to_owned(),
                            job: job.id.0,
                        });
                    }
                    run + 1
                }
            };
            let Some(ports) = self.ports_for(server, held, (&every_run, next))? else {
                continue;
            };
            let request = self.request(server, &ports, format!("{every_run}{next}"))?;
            let now = self.clock.now();
            let actor = self.actor;
            match self.jobs().launch_until_stopped(&request, actor, now) {
                Ok(job) => {
                    return Ok((self.jobs().observe(job.id, now)?, false));
                }
                Err(jobs::Error::TagTaken { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn once_ready(
        &mut self,
        server: &DevServer,
        mut job: Job,
        waited: &Stopwatch,
    ) -> Result<(Job, Readiness), Error> {
        let Some((when, limit)) = server.readiness() else {
            return Ok((job, Readiness::Unknown));
        };
        let mut looks = ReadyLooks::of(when, &job);
        loop {
            let now = self.clock.now();
            let readiness = looks.readiness(self.store, self.os, &job, self.actor, now)?;
            let left = limit.saturating_sub(waited.elapsed(self.clock));
            if matches!(readiness, Readiness::Ready { .. })
                || job.state.is_final()
                || left <= SignedDuration::ZERO
                || self.clock.is_called_off()
            {
                return Ok((job, readiness));
            }
            self.clock.sleep(looks.again_after().min(left));
            self.jobs().refuse_one_under_another_runner(&job)?;
            let now = self.clock.now();
            job = self.jobs().observe(job.id, now)?;
        }
    }

    fn judged(&mut self, server: &DevServer, job: Job) -> Result<(Job, Readiness), Error> {
        let readiness = match server.readiness() {
            None => Readiness::Unknown,
            Some((when, _)) => {
                let now = self.clock.now();
                ReadyLooks::of(when, &job).readiness(self.store, self.os, &job, self.actor, now)?
            }
        };
        Ok((job, readiness))
    }

    pub fn show(&mut self, name: &str) -> Result<DevServerNow, Error> {
        let server = self.called(name)?.clone();
        let checkout = real(self.checkout);
        let _entered = self.span("show", name, &checkout).entered();
        let latest = self.latest(&tag_of_every_run(name, self.checkout))?;
        let judged = latest
            .map(|latest| self.judged(&server, latest.job))
            .transpose()?;
        self.now(&server, &checkout, judged)
    }

    pub fn show_all(&mut self) -> Result<Vec<DevServerNow>, Error> {
        let named = self.named;
        named.iter().map(|server| self.show(&server.name)).collect()
    }

    pub fn stop(&mut self, name: &str) -> Result<StoppedDevServer, Error> {
        self.called(name)?;
        let checkout = real(self.checkout);
        let _entered = self.span("stop", name, &checkout).entered();
        let latest = self.latest(&tag_of_every_run(name, self.checkout))?;
        let Some(job) = latest
            .map(|latest| latest.job)
            .filter(|job| !job.state.is_final())
        else {
            return Ok(StoppedDevServer {
                was_running: false,
                now: self.show(name)?,
            });
        };
        self.stop_the_run(name, &checkout, job)
    }

    fn stop_the_run(
        &mut self,
        name: &str,
        checkout: &Path,
        job: Job,
    ) -> Result<StoppedDevServer, Error> {
        let server = self.called(name).cloned().unwrap_or_else(|_| {
            let memory_max = job.spec.memory_max.unwrap_or_default();
            DevServer::new(name, job.spec.command.clone(), memory_max)
        });
        let now = self.clock.now();
        let note = format!(
            "asked to stop the dev server {name} of {}",
            checkout.display()
        );
        let actor = self.actor;
        let after = self
            .jobs()
            .stop_within_reach(job.id, actor, &note, now)?
            .job;
        let ended = self.once_ended(after)?;
        let judged = self.judged(&server, ended)?;
        Ok(StoppedDevServer {
            was_running: true,
            now: self.now(&server, checkout, Some(judged))?,
        })
    }

    fn ports_for(
        &mut self,
        server: &DevServer,
        held: HeldPort,
        (every_run, next): (&str, u64),
    ) -> Result<Option<Vec<DevServerPort>>, Error> {
        if server.ports.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let asked = server
            .ports
            .iter()
            .flat_map(|asked| asked.from.clone())
            .collect();
        let listening = self
            .os
            .who_listens(&asked)
            .map_err(|why| Error::PortsUnread {
                server: server.name.clone(),
                why,
            })?;
        let another_started = self
            .latest(every_run)?
            .is_some_and(|latest| latest.run >= next);
        if another_started {
            return Ok(None);
        }
        PortsWanted {
            server,
            named: self.named,
            checkout: &real(self.checkout),
            listening: &listening,
            held,
            now: self.clock.now(),
        }
        .give(self.store)
        .map(Some)
    }

    fn called(&self, name: &str) -> Result<&DevServer, Error> {
        self.named
            .iter()
            .find(|server| server.name == name)
            .ok_or_else(|| Error::NotADevServer {
                name: name.to_owned(),
                names: self
                    .named
                    .iter()
                    .map(DevServer::name)
                    .collect::<Vec<_>>()
                    .join(", "),
            })
    }

    fn span(&self, action: &str, server: &str, checkout: &Path) -> tracing::Span {
        tracing::info_span!(
            "dev_server",
            server,
            action,
            checkout = %checkout.display()
        )
    }

    fn jobs(&mut self) -> Jobs<'_> {
        Jobs::new(self.store, self.os)
    }

    fn latest(&mut self, every_run: &str) -> Result<Option<Latest>, Error> {
        let now = self.clock.now();
        let mut jobs = self.jobs();
        let latest = jobs
            .tagged_from(every_run)?
            .into_iter()
            .filter_map(|job| {
                let run = job.tag.as_deref()?.strip_prefix(every_run)?.parse().ok()?;
                Some(Latest { run, job })
            })
            .max_by_key(|latest| latest.run);
        Ok(match latest {
            Some(Latest { run, job }) => Some(Latest {
                run,
                job: jobs.observe(job.id, now)?,
            }),
            None => None,
        })
    }

    fn once_ended(&mut self, job: Job) -> Result<Job, Error> {
        let patience = SignedDuration::try_from(self.stop_timeout)
            .unwrap_or(SignedDuration::MAX)
            .saturating_add(ENDS_AFTER_ITS_STOP_TIMEOUT_WITHIN);
        let waited = Stopwatch::start(self.clock);
        let mut job = job;
        while !job.state.is_final()
            && waited.elapsed(self.clock) < patience
            && !self.clock.is_called_off()
        {
            self.jobs().refuse_one_under_another_runner(&job)?;
            self.clock.sleep(LOOKS_FOR_THE_END_EVERY);
            let now = self.clock.now();
            job = self.jobs().observe(job.id, now)?;
        }
        Ok(job)
    }

    fn request(
        &self,
        server: &DevServer,
        ports: &[DevServerPort],
        tag: String,
    ) -> Result<Request, Error> {
        let output_dir = self.state_dir.join(JOBS_DIR);
        std::fs::create_dir_all(&output_dir).map_err(|source| Error::Io {
            what: "create",
            path: output_dir.clone(),
            source,
        })?;
        let mut env = self.env.clone();
        env.extend(
            ports
                .iter()
                .map(|kept| (kept.env.clone(), kept.port.to_string())),
        );
        env.insert(
            String::from(WF_STATE_DIR),
            self.state_dir.to_string_lossy().into_owned(),
        );
        Ok(Request {
            command: server.command.clone(),
            dir: real(self.checkout),
            env,
            output_dir,
            memory_max: Some(server.memory_max),
            memory_needed: None,
            slots: Vec::new(),
            merge_check: false,
            stop_timeout: self.stop_timeout,
            time_limit: None,
            tag: Some(tag),
            sandbox: None,
        })
    }

    fn now(
        &mut self,
        server: &DevServer,
        checkout: &Path,
        latest: Option<(Job, Readiness)>,
    ) -> Result<DevServerNow, Error> {
        let ports = kept_for(self.store, checkout, server)?;
        let jobs = self.jobs();
        let last_run = latest
            .map(|(job, readiness)| {
                if !job.state.is_final() {
                    jobs.stop_following(job.id);
                }
                Ok::<_, Error>(DevServerRun {
                    job: job.id,
                    state: job.state,
                    since: job.ended_at.unwrap_or(job.launched_at),
                    ended: job.ending.as_ref().map(|ending| ending.ended.clone()),
                    not_followed: jobs
                        .under_another_runner(&job)
                        .map(|under| under.to_string()),
                    readiness,
                    log_tail: output_tail(&job.spec.output)?,
                    log: job.spec.output,
                })
            })
            .transpose()?;
        Ok(DevServerNow {
            server: server.name.clone(),
            checkout: checkout.to_path_buf(),
            ports,
            last_run,
        })
    }
}

fn as_text<S: Serializer>(value: &impl std::fmt::Display, to: S) -> Result<S::Ok, S::Error> {
    to.collect_str(value)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DevServerRun {
    pub job: JobId,
    #[serde(serialize_with = "as_text")]
    pub state: State,
    pub since: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<Ended>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_followed: Option<String>,
    pub readiness: Readiness,
    pub log: PathBuf,
    pub log_tail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DevServerNow {
    pub server: String,
    pub checkout: PathBuf,
    pub ports: Vec<DevServerPort>,
    pub last_run: Option<DevServerRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StartedDevServer {
    pub already_running: bool,
    pub waited_ms: i64,
    #[serde(flatten)]
    pub now: DevServerNow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoppedDevServer {
    pub was_running: bool,
    #[serde(flatten)]
    pub now: DevServerNow,
}

impl DevServerRun {
    fn log_in_words(&self) -> String {
        let log = self.log.display();
        match self.log_tail.trim_end() {
            "" => format!("Its log is {log}, and is empty."),
            tail => format!("Its log is {log}, and ends:\n{tail}"),
        }
    }
}

impl DevServerNow {
    pub fn is_up(&self) -> bool {
        self.last_run
            .as_ref()
            .is_some_and(|run| !run.state.is_final() && run.state != State::Stopping)
    }

    pub fn has_ended(&self) -> bool {
        self.last_run
            .as_ref()
            .is_none_or(|run| run.state.is_final())
    }

    pub fn in_words(&self) -> String {
        let place = format!(
            "the dev server {} of {}",
            self.server,
            self.checkout.display()
        );
        let Some(run) = &self.last_run else {
            return format!(
                "{place} has not been started.{}",
                addresses_in_words(&self.ports)
            );
        };
        let DevServerRun { job, since, .. } = run;
        let stands = match (&run.ended, run.state) {
            (Some(ended), _) => format!("is not running: job {job} ended at {since}, {ended}"),
            (None, State::Launching) => format!("is starting as job {job}, since {since}"),
            (None, State::Stopping) => {
                format!("is being stopped: it is job {job}, started at {since}")
            }
            (None, state) => format!("is {state} as job {job}, since {since}"),
        };
        let not_followed = run
            .not_followed
            .as_ref()
            .map_or_else(String::new, |why| format!(" It may have ended: {why}."));
        let readiness = run.readiness.in_words(run.state.is_final());
        format!(
            "{place} {stands}.{not_followed}{}{readiness} {}",
            addresses_in_words(&self.ports),
            run.log_in_words()
        )
    }
}

impl StartedDevServer {
    fn readiness(&self) -> Option<&Readiness> {
        self.now.last_run.as_ref().map(|run| &run.readiness)
    }

    pub fn may_be_used(&self) -> bool {
        let is_known_unready = matches!(
            self.readiness(),
            Some(Readiness::NotReady { .. } | Readiness::NoLongerReady { .. })
        );
        self.now.is_up() && !is_known_unready
    }

    pub fn in_words(&self) -> String {
        let began = if self.already_running {
            "not started again"
        } else {
            "started"
        };
        let came_of_it = match self.readiness() {
            _ if self.now.has_ended() => String::from(", and it ended"),
            _ if !self.now.is_up() => String::from(", and it is being stopped"),
            Some(Readiness::Ready { .. }) => String::from(" and ready"),
            Some(Readiness::NotReady { .. } | Readiness::NoLongerReady { .. }) => format!(
                ", still running and not ready after a wait of {:#}",
                SignedDuration::from_millis(self.waited_ms)
            ),
            Some(Readiness::Unknown) | None => String::new(),
        };
        format!("{began}{came_of_it}: {}", self.now.in_words())
    }
}

impl StoppedDevServer {
    pub fn in_words(&self) -> String {
        let now = self.now.in_words();
        match (self.was_running, self.now.has_ended()) {
            (false, _) => format!("nothing to stop: {now}"),
            (true, true) => format!("stopped: {now}"),
            (true, false) => format!("not ended yet: {now}"),
        }
    }
}
