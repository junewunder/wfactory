use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use jobs::Job;
use machines::Machine;
use machines::server_readiness::{Event, State};
use os::{Listeners, Os, Processes};
use serde::Serialize;
use serde_json::json;
use store::{Store, Transition};

use crate::Error;

pub(crate) const READY_WITHIN: SignedDuration = SignedDuration::from_secs(60);
const LOOKS_AGAIN_AFTER: SignedDuration = SignedDuration::from_millis(100);
const LOOKS_AT_ANOTHERS_AGAIN_AFTER: SignedDuration = SignedDuration::from_secs(1);
const ACCEPTS_WITHIN: Duration = Duration::from_secs(1);
const READS_AT_ONCE: u64 = 64 * 1024;
const LOCALHOST: &str = "localhost";
const WITHIN_MS: &str = "within_ms";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadyWhen {
    LogHas(String),
    Accepts(String),
}

impl ReadyWhen {
    pub fn log_has(text: &str) -> ReadyWhen {
        ReadyWhen::LogHas(text.to_owned())
    }

    pub fn accepts(address: &str) -> ReadyWhen {
        ReadyWhen::Accepts(address.to_owned())
    }

    pub fn in_words(&self) -> String {
        match self {
            ReadyWhen::LogHas(text) => format!("its log has {text:?}"),
            ReadyWhen::Accepts(address) => format!("it accepts a connection on {address}"),
        }
    }

    pub(crate) fn refused(&self) -> Option<String> {
        match self {
            ReadyWhen::LogHas(text) => text.trim().is_empty().then(|| {
                String::from(
                    "is ready when its log has an empty text, which every log has: give a text it prints once it serves, such as \"ready in\"",
                )
            }),
            ReadyWhen::Accepts(address) => addresses(address).is_empty().then(|| {
                format!(
                    "is ready when {address:?} accepts a connection, which is no address of this machine alone: give a loopback address and its port, such as localhost:5173, 127.0.0.1:5173 or [::1]:5173"
                )
            }),
        }
    }
}

fn addresses(address: &str) -> Vec<SocketAddr> {
    let on_localhost = address
        .strip_prefix(LOCALHOST)
        .and_then(|rest| rest.strip_prefix(':')?.parse::<u16>().ok());
    let mut all: Vec<SocketAddr> = match on_localhost {
        Some(port) => vec![
            (Ipv4Addr::LOCALHOST, port).into(),
            (Ipv6Addr::LOCALHOST, port).into(),
        ],
        None => address.parse().into_iter().collect(),
    };
    all.retain(|address| address.ip().is_loopback() && address.port() != 0);
    all
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Readiness {
    Unknown,
    NotReady { why: String },
    Ready { within_ms: i64 },
    NoLongerReady { within_ms: i64, why: String },
}

fn of_its_start(within_ms: i64) -> String {
    let within = SignedDuration::from_millis(within_ms);
    format!("within {within:#} of its start")
}

impl Readiness {
    pub(crate) fn in_words(&self, has_ended: bool) -> String {
        match (self, has_ended) {
            (Readiness::Unknown, true) => String::new(),
            (Readiness::Unknown, false) => {
                String::from(" Whether it is ready is unknown: the factory gives no way to tell.")
            }
            (Readiness::NotReady { why }, true) => format!(" It was not seen ready: {why}."),
            (Readiness::NotReady { why }, false) => format!(" It is not ready: {why}."),
            (Readiness::Ready { within_ms }, false) => {
                format!(" It is ready, and was {}.", of_its_start(*within_ms))
            }
            (Readiness::Ready { within_ms }, true)
            | (Readiness::NoLongerReady { within_ms, .. }, true) => {
                format!(" It was ready {}.", of_its_start(*within_ms))
            }
            (Readiness::NoLongerReady { within_ms, why }, false) => format!(
                " It was ready {}, and is not now: {why}.",
                of_its_start(*within_ms)
            ),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Look {
    Ready,
    NotReady(String),
    CannotTell(String),
}

struct LogSearch {
    log: PathBuf,
    text: Vec<u8>,
    read: u64,
    unsearched: Vec<u8>,
    found: bool,
}

impl LogSearch {
    fn new(log: PathBuf, text: &str) -> LogSearch {
        LogSearch {
            log,
            text: text.as_bytes().to_vec(),
            read: 0,
            unsearched: Vec::new(),
            found: false,
        }
    }

    fn finds(&mut self) -> std::io::Result<bool> {
        if self.found {
            return Ok(true);
        }
        let mut log = match File::open(&self.log) {
            Ok(log) => log,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        log.seek(SeekFrom::Start(self.read))?;
        loop {
            let read = (&log)
                .take(READS_AT_ONCE)
                .read_to_end(&mut self.unsearched)?;
            if read == 0 {
                return Ok(false);
            }
            self.read = self
                .read
                .saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
            self.found = self
                .unsearched
                .windows(self.text.len().max(1))
                .any(|part| part == self.text);
            if self.found {
                return Ok(true);
            }
            let may_begin_it = self.text.len().saturating_sub(1);
            let searched = self.unsearched.len().saturating_sub(may_begin_it);
            self.unsearched.drain(..searched);
        }
    }
}

enum Looked {
    Log(LogSearch),
    Addresses(Vec<SocketAddr>),
}

pub(crate) struct ReadyLooks<'a> {
    when: &'a ReadyWhen,
    looked: Looked,
    again_after: SignedDuration,
}

impl ReadyLooks<'_> {
    pub(crate) fn of<'a>(when: &'a ReadyWhen, job: &Job) -> ReadyLooks<'a> {
        ReadyLooks {
            when,
            looked: match when {
                ReadyWhen::LogHas(text) => {
                    Looked::Log(LogSearch::new(job.spec.output.clone(), text))
                }
                ReadyWhen::Accepts(address) => Looked::Addresses(addresses(address)),
            },
            again_after: LOOKS_AGAIN_AFTER,
        }
    }

    pub(crate) fn again_after(&self) -> SignedDuration {
        self.again_after
    }

    pub(crate) fn readiness(
        &mut self,
        store: &mut Store,
        os: &dyn Os,
        job: &Job,
        actor: &str,
        now: Timestamp,
    ) -> Result<Readiness, Error> {
        let before = seen_ready(&store.transitions(State::NAME, job.id.0)?);
        let stays_ready = job.state.is_final() || matches!(self.looked, Looked::Log(_));
        if let Some(within_ms) = before
            && stays_ready
        {
            return Ok(Readiness::Ready { within_ms });
        }
        let (why, again_after) = match self.look(os, job)? {
            Look::Ready => {
                let within_ms = match before {
                    Some(within_ms) => within_ms,
                    None => self.keep_first_sight(store, job, actor, now)?,
                };
                return Ok(Readiness::Ready { within_ms });
            }
            Look::NotReady(why) => (why, LOOKS_AGAIN_AFTER),
            Look::CannotTell(why) => (why, LOOKS_AT_ANOTHERS_AGAIN_AFTER),
        };
        self.again_after = again_after;
        Ok(match before {
            Some(within_ms) => Readiness::NoLongerReady { within_ms, why },
            None => Readiness::NotReady { why },
        })
    }

    fn look(&mut self, os: &dyn Os, job: &Job) -> Result<Look, Error> {
        match &mut self.looked {
            Looked::Log(search) => {
                let found = search.finds().map_err(|source| Error::Io {
                    what: "read",
                    path: search.log.clone(),
                    source,
                })?;
                Ok(if found {
                    Look::Ready
                } else {
                    Look::NotReady(format!("its log does not have {:?}", self.words()))
                })
            }
            Looked::Addresses(_) if job.state.is_final() => Ok(Look::NotReady(String::from(
                "nobody saw it accept a connection before it ended",
            ))),
            Looked::Addresses(addresses) => Ok(look_at_all(os, job, addresses)),
        }
    }

    fn words(&self) -> &str {
        match self.when {
            ReadyWhen::LogHas(words) | ReadyWhen::Accepts(words) => words,
        }
    }

    fn keep_first_sight(
        &self,
        store: &mut Store,
        job: &Job,
        actor: &str,
        now: Timestamp,
    ) -> Result<i64, Error> {
        let mut change = store.change()?;
        let kept = store::transitions(change.sql(), State::NAME, job.id.0)?;
        if let Some(within_ms) = seen_ready(&kept) {
            return Ok(within_ms);
        }
        let within = job
            .ended_at
            .unwrap_or(now)
            .duration_since(job.launched_at)
            .max(SignedDuration::ZERO);
        let within_ms = i64::try_from(within.as_millis()).unwrap_or(i64::MAX);
        change.transition(
            job.id.0,
            State::INITIAL,
            Event::SeeReady,
            actor,
            &self.when.in_words(),
            json!({ WITHIN_MS: within_ms }),
            now,
        )?;
        change.commit()?;
        Ok(within_ms)
    }
}

fn seen_ready(kept: &[Transition]) -> Option<i64> {
    kept.last()?.detail.get(WITHIN_MS)?.as_i64()
}

fn look_at_all(os: &dyn Os, job: &Job, addresses: &[SocketAddr]) -> Look {
    let mut own = Vec::new();
    for address in addresses {
        match os::listeners_at(*address) {
            Ok(Listeners::Nobody) => {}
            Ok(Listeners::Unnamed) => {
                if accepts(*address).is_ok() {
                    return Look::CannotTell(format!(
                        "something answers on {address}, and wf cannot tell whether it is this server, since it may not see which process that is"
                    ));
                }
            }
            Ok(Listeners::Holding(sockets)) => {
                if let Some(pid) = held_by_another(os, job, &sockets) {
                    return Look::CannotTell(format!(
                        "process {pid} holds {address}, and wf cannot tell that it belongs to this server"
                    ));
                }
                own.push(*address);
            }
            Err(why) => {
                return Look::CannotTell(format!(
                    "wf cannot tell which process holds {address}: {why}"
                ));
            }
        }
    }
    let mut why = format!(
        "nothing listens on {}",
        addresses
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" or ")
    );
    for address in own {
        match accepts(address) {
            Ok(()) => return Look::Ready,
            Err(error) => why = format!("it listens on {address} and accepts nothing: {error}"),
        }
    }
    Look::NotReady(why)
}

fn accepts(address: SocketAddr) -> std::io::Result<()> {
    TcpStream::connect_timeout(&address, ACCEPTS_WITHIN).map(drop)
}

fn held_by_another(os: &dyn Os, job: &Job, sockets: &[Vec<u32>]) -> Option<u32> {
    sockets
        .iter()
        .find(|holders| !holders.iter().any(|pid| is_of_the_job(os, job, *pid)))
        .and_then(|holders| holders.first().copied())
}

fn is_of_the_job(os: &dyn Os, job: &Job, pid: u32) -> bool {
    if let Some(name) = os.job_of_process(pid) {
        return name == job.name;
    }
    let Ok(listed) = os::Ps::default().list() else {
        return false;
    };
    let mut at = pid;
    for _ in 0..listed.len() {
        let Some(process) = listed.iter().find(|listed| listed.process.pid == at) else {
            return false;
        };
        at = process.parent;
        if let Some(name) = os.job_of_process(at) {
            return name == job.name;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::{LogSearch, READS_AT_ONCE, ReadyWhen, addresses};

    #[test]
    fn a_text_is_found_however_the_log_grows_around_it_and_only_when_it_is_whole() {
        let mut log = tempfile::NamedTempFile::new().unwrap();
        let mut search = LogSearch::new(log.path().to_owned(), "ready in");
        assert!(!search.finds().unwrap());
        let before_the_end_of_a_read = usize::try_from(READS_AT_ONCE).unwrap() - 3;
        log.write_all(&vec![b'.'; before_the_end_of_a_read])
            .unwrap();
        log.write_all(b"ready").unwrap();
        assert!(!search.finds().unwrap());
        assert!(!search.finds().unwrap());
        log.write_all(b" in 320 ms").unwrap();
        assert!(search.finds().unwrap());
        let mut anew = LogSearch::new(log.path().to_owned(), "ready in");
        assert!(anew.finds().unwrap());
    }

    #[test]
    fn a_log_that_is_not_there_yet_has_no_text() {
        let folder = tempfile::tempdir().unwrap();
        let mut search = LogSearch::new(folder.path().join("1.out"), "ready");
        assert!(!search.finds().unwrap());
    }

    #[test]
    fn only_an_address_of_this_machine_alone_can_say_that_a_server_is_ready() {
        assert_eq!(
            addresses("localhost:5173")
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["127.0.0.1:5173", "[::1]:5173"]
        );
        for taken in ["localhost:5173", "127.0.0.1:80", "[::1]:80"] {
            assert_eq!(ReadyWhen::accepts(taken).refused(), None);
        }
        for refused in [
            "http://localhost:5173",
            "localhost",
            "localhost:0",
            "0.0.0.0:5173",
            "192.0.2.1:80",
            "example.com:80",
            "",
        ] {
            let why = ReadyWhen::accepts(refused).refused().unwrap();
            assert!(why.contains("give a loopback address"), "{why}");
        }
        assert!(ReadyWhen::log_has(" ").refused().is_some());
    }
}
