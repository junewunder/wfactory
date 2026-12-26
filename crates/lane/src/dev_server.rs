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
use crate::session::WF_STATE_DIR;
use crate::tree_asked::{real, tree_mark};
use crate::{Error, JOBS_DIR};

pub const DEV_COMMAND: &str = "dev";
const LOOKS_FOR_THE_END_EVERY: SignedDuration = SignedDuration::from_millis(100);
const ENDS_AFTER_ITS_STOP_TIMEOUT_WITHIN: SignedDuration = SignedDuration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevServer {
    name: String,
    command: Vec<String>,
    memory_max: u64,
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
            ports: Vec::new(),
        }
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
        self.ports.iter().enumerate().find_map(|(n, asked)| {
            asked
                .refused(&self.ports[..n])
                .map(|why| format!("the dev server {name:?} {why}"))
        })
    }
}

fn tag_of_every_run(server: &str, checkout: &Path) -> String {
    format!("dev:{server}.{}.r", tree_mark(checkout))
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
        let _entered = self.span("start", name).entered();
        let every_run = tag_of_every_run(name, self.checkout);
        loop {
            let next = match self.latest(&every_run)? {
                None => 1,
                Some(Latest { job, .. }) if is_up(&job) => {
                    self.jobs().refuse_one_under_another_runner(&job)?;
                    return Ok(StartedDevServer {
                        already_running: true,
                        now: self.now(&server, Some(job))?,
                    });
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
            let Some(ports) = self.ports_for(&server, held, (&every_run, next))? else {
                continue;
            };
            let request = self.request(&server, &ports, format!("{every_run}{next}"))?;
            let now = self.clock.now();
            let actor = self.actor;
            match self.jobs().launch_until_stopped(&request, actor, now) {
                Ok(job) => {
                    let job = self.jobs().observe(job.id, now)?;
                    return Ok(StartedDevServer {
                        already_running: false,
                        now: self.now(&server, Some(job))?,
                    });
                }
                Err(jobs::Error::TagTaken { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub fn show(&mut self, name: &str) -> Result<DevServerNow, Error> {
        let server = self.called(name)?.clone();
        let _entered = self.span("show", name).entered();
        let latest = self.latest(&tag_of_every_run(name, self.checkout))?;
        self.now(&server, latest.map(|latest| latest.job))
    }

    pub fn show_all(&mut self) -> Result<Vec<DevServerNow>, Error> {
        let named = self.named;
        named.iter().map(|server| self.show(&server.name)).collect()
    }

    pub fn stop(&mut self, name: &str) -> Result<StoppedDevServer, Error> {
        let server = self.called(name)?.clone();
        let _entered = self.span("stop", name).entered();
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
        let now = self.clock.now();
        let note = format!("asked to stop the dev server {name}");
        let actor = self.actor;
        let after = self
            .jobs()
            .stop_within_reach(job.id, actor, &note, now)?
            .job;
        let ended = self.once_ended(after)?;
        Ok(StoppedDevServer {
            was_running: true,
            now: self.now(&server, Some(ended))?,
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

    fn span(&self, action: &str, server: &str) -> tracing::Span {
        tracing::info_span!(
            "dev_server",
            server,
            action,
            checkout = %self.checkout.display()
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

    fn now(&mut self, server: &DevServer, latest: Option<Job>) -> Result<DevServerNow, Error> {
        let checkout = real(self.checkout);
        let ports = kept_for(self.store, &checkout, server)?;
        let jobs = self.jobs();
        let last_run = latest
            .map(|job| {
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
                    log_tail: output_tail(&job.spec.output)?,
                    log: job.spec.output,
                })
            })
            .transpose()?;
        Ok(DevServerNow {
            server: server.name.clone(),
            checkout,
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
        format!(
            "{place} {stands}.{not_followed}{} {}",
            addresses_in_words(&self.ports),
            run.log_in_words()
        )
    }
}

impl StartedDevServer {
    pub fn in_words(&self) -> String {
        let now = self.now.in_words();
        if self.already_running {
            format!("not started again: {now}")
        } else if self.now.is_up() {
            format!("started: {now}")
        } else {
            format!("started, and it ended at once: {now}")
        }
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
