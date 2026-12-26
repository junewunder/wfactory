use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use jobs::{
    EndsByItself, FOUND_ROOM_EVENT, HeldForACheck, JobId, Jobs, LAUNCHED_EVENT,
    LEFT_WITHOUT_ROOM_EVENT, Limit, MARGIN_FLOOR, PlaceFor, Promise, REFUSED_EVENT, RETURNS_HELD,
    Room, Slot, SlotHold, UnderAnotherRunner, WAIT_HEARD_WITHIN, WAITS_FOR_ROOM_EVENT,
    bytes_in_words, until_then_in_words,
};
use os::{ADMISSION_DIR_ENV, Admits, Cores, JobName, Memory, Os, Processes, ProcessesUnread};
use serde::Serialize;
use serde_json::Value;

use crate::commands::table;
use crate::logging::log_path;
use crate::output::Render;

pub const REFUSED_WITHIN: SignedDuration = SignedDuration::from_mins(5);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Waiting {
    pub wait: String,
    pub argv: String,
    pub dir: String,
    pub tag: Option<String>,
    pub since: Timestamp,
    pub last_heard: Timestamp,
    pub pid: Option<u32>,
    pub why: String,
    pub in_line: Vec<PlaceFor>,
    #[serde(skip)]
    pub said_in_line: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refused {
    pub argv: String,
    pub dir: String,
    pub tag: Option<String>,
    pub first_refused: Timestamp,
    pub last_refused: Timestamp,
    pub refusals: u32,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Queue {
    pub waiting: Vec<Waiting>,
    pub refused: Vec<Refused>,
    pub may_have_ended: Option<ProcessesUnread>,
}

impl Queue {
    pub fn of(logged: Vec<Waiting>, refused: Vec<Refused>, processes: &dyn Processes) -> Queue {
        let (waiting, may_have_ended) = match still_running(&logged, processes) {
            Ok(running) => (running, None),
            Err(unread) => (logged, Some(unread)),
        };
        Queue {
            waiting,
            refused,
            may_have_ended,
        }
    }
}

pub fn queue_in_log(
    state_dir: &Path,
    processes: &dyn Processes,
    now: Timestamp,
) -> Result<Queue, String> {
    let log = log_path(state_dir);
    if !log.exists() {
        return Ok(Queue::default());
    }
    let unread = |error: logdb::Error| format!("cannot read the log at {}: {error}", log.display());
    let reader = logdb::Reader::open(&log, None).map_err(unread)?;
    let named_within = |name: &str, age: SignedDuration| {
        let mut events = reader.events(&logdb::Filter {
            name: Some(name.to_owned()),
            since_micros: Some(now.as_microsecond().saturating_sub(age.as_micros() as i64)),
            limit: u32::MAX,
            ..logdb::Filter::default()
        })?;
        events.sort_by_key(|event| (event.at_micros, event.id));
        Ok(events)
    };
    let mut over = named_within(FOUND_ROOM_EVENT, WAIT_HEARD_WITHIN).map_err(unread)?;
    over.extend(named_within(LEFT_WITHOUT_ROOM_EVENT, WAIT_HEARD_WITHIN).map_err(unread)?);
    let logged = waiting_among(
        &named_within(WAITS_FOR_ROOM_EVENT, WAIT_HEARD_WITHIN).map_err(unread)?,
        &over,
    );

    let refused = refused_among(
        &named_within(REFUSED_EVENT, REFUSED_WITHIN).map_err(unread)?,
        &named_within(LAUNCHED_EVENT, REFUSED_WITHIN).map_err(unread)?,
    );
    Ok(Queue::of(logged, refused, processes))
}

fn text<'e>(event: &'e logdb::EventRow, field: &str) -> &'e str {
    event
        .fields
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn at(event: &logdb::EventRow) -> Timestamp {
    Timestamp::from_microsecond(event.at_micros).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn why(event: &logdb::EventRow) -> String {
    without_no_room(text(event, "why"))
}

fn without_no_room(why: &str) -> String {
    why.strip_prefix("no room: ").unwrap_or(why).to_owned()
}

fn tag(event: &logdb::EventRow) -> Option<String> {
    event
        .fields
        .get("tag")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

pub fn still_running(
    logged: &[Waiting],
    processes: &dyn Processes,
) -> Result<Vec<Waiting>, ProcessesUnread> {
    if logged.iter().all(|waiting| waiting.pid.is_none()) {
        return Ok(logged.to_vec());
    }
    let listed = processes.list()?;
    let runs = |waiting: &&Waiting| {
        waiting.pid.is_none_or(|pid| {
            listed
                .iter()
                .any(|listed| listed.process.pid == pid && listed.has_run_since(waiting.last_heard))
        })
    };
    Ok(logged.iter().filter(runs).cloned().collect())
}

pub fn waiting_among(beats: &[logdb::EventRow], over: &[logdb::EventRow]) -> Vec<Waiting> {
    let mut waiting: BTreeMap<&str, Waiting> = BTreeMap::new();
    for beat in beats {
        let wait = text(beat, "wait");
        if wait.is_empty() {
            continue;
        }
        let waited_ms = beat
            .fields
            .get("waited_ms")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        waiting.insert(
            wait,
            Waiting {
                wait: wait.to_owned(),
                argv: text(beat, "argv").to_owned(),
                dir: text(beat, "dir").to_owned(),
                tag: tag(beat),
                since: at(beat) - SignedDuration::from_millis(waited_ms),
                last_heard: at(beat),
                pid: beat
                    .fields
                    .get("pid")
                    .and_then(Value::as_u64)
                    .and_then(|pid| u32::try_from(pid).ok()),
                why: why(beat),
                in_line: Vec::new(),
                said_in_line: beat
                    .fields
                    .get("in_line")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            },
        );
    }
    for ended in over {
        waiting.remove(text(ended, "wait"));
    }
    let mut waiting: Vec<Waiting> = waiting.into_values().collect();
    waiting.sort_by(|a, b| (a.since, &a.wait).cmp(&(b.since, &b.wait)));
    waiting
}

fn waiting_as_the_line_stands(logged: Vec<Waiting>, room: &Room, own_prefix: &str) -> Vec<Waiting> {
    let mut waiting: Vec<Waiting> = room
        .line
        .iter()
        .filter(|ticket| !ticket.resting)
        .filter_map(|ticket| {
            let said = ticket.said.as_ref()?;
            (said.factory == own_prefix).then(|| Waiting {
                wait: ticket.wait.to_string(),
                argv: said.argv.clone(),
                dir: said.dir.clone(),
                tag: said.tag.clone(),
                since: said.since,
                last_heard: ticket.heard_at,
                pid: Some(said.pid),
                why: without_no_room(&said.why),
                in_line: Vec::new(),
                said_in_line: true,
            })
        })
        .collect();
    for seen in logged {
        let is_listed = waiting.iter().any(|listed| listed.wait == seen.wait);
        let stands = room
            .line
            .iter()
            .any(|ticket| !ticket.resting && ticket.wait.as_str() == seen.wait);
        let its_place_is_over = seen.said_in_line && !stands && room.unseen.is_none();
        if !is_listed && !its_place_is_over {
            waiting.push(seen);
        }
    }
    for waiting in &mut waiting {
        waiting.in_line = room.places_of(&waiting.wait);
    }
    waiting.sort_by(|a, b| (a.since, &a.wait).cmp(&(b.since, &b.wait)));
    waiting
}

pub fn refused_among(refusals: &[logdb::EventRow], launches: &[logdb::EventRow]) -> Vec<Refused> {
    let asked = |event: &logdb::EventRow| {
        (
            text(event, "argv").to_owned(),
            text(event, "dir").to_owned(),
            tag(event),
        )
    };
    let mut events: Vec<(&logdb::EventRow, bool)> = refusals
        .iter()
        .map(|refusal| (refusal, false))
        .chain(launches.iter().map(|launch| (launch, true)))
        .collect();
    events.sort_by_key(|(event, _)| (event.at_micros, event.id));
    let mut refused: BTreeMap<(String, String, Option<String>), Refused> = BTreeMap::new();
    for (event, launched) in events {
        let key = asked(event);
        if launched {
            refused.remove(&key);
            continue;
        }
        let (argv, dir, tag) = key.clone();
        refused
            .entry(key)
            .and_modify(|seen| {
                seen.last_refused = at(event);
                seen.refusals += 1;
                seen.why = why(event);
            })
            .or_insert_with(|| Refused {
                argv,
                dir,
                tag,
                first_refused: at(event),
                last_refused: at(event),
                refusals: 1,
                why: why(event),
            });
    }
    let mut refused: Vec<Refused> = refused.into_values().collect();
    refused.sort_by(|a, b| (a.first_refused, &a.argv).cmp(&(b.first_refused, &b.argv)));
    refused
}

pub type NamesFactoriesWithin = fn(&Path) -> BTreeMap<String, String>;

pub fn named_elsewhere(
    room: &Room,
    own_prefix: &str,
    names_by_prefix: Option<impl FnOnce() -> BTreeMap<String, String>>,
) -> BTreeMap<JobName, String> {
    let promised = room.promised.iter().map(|promise| &promise.name);
    let holders = room.slots.iter().flat_map(|slot| &slot.held_by);
    let elsewhere: Vec<&JobName> = promised
        .chain(holders)
        .filter(|name| !name.as_str().starts_with(own_prefix))
        .collect();
    let (false, Some(names_by_prefix)) = (elsewhere.is_empty(), names_by_prefix) else {
        return BTreeMap::new();
    };
    let names_by_prefix = names_by_prefix();
    elsewhere
        .into_iter()
        .filter_map(|job| {
            let (_, name) = names_by_prefix
                .iter()
                .find(|(prefix, _)| job.as_str().starts_with(prefix.as_str()))?;
            Some((job.clone(), name.clone()))
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct RoomShown {
    #[serde(skip_serializing_if = "Option::is_none")]
    admits_apart_in: Option<String>,
    disk: jobs::DiskSpace,
    available: Memory,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_pressure: Option<os::MemoryPressure>,
    reserve: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    reserve_ends: Option<EndsByItself>,
    promised: Vec<Promise>,
    held_for_others: u64,
    margin: u64,
    margin_asked_by: Option<JobName>,
    held_for_merge_checks: Vec<HeldForACheck>,
    left: Option<u64>,
    cores: Cores,
    slots: Vec<SlotShown>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    factory_of: BTreeMap<JobName, String>,
    unseen: Option<String>,
    waiting: Vec<Waiting>,
    refused: Vec<Refused>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting_unread: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting_may_have_ended: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    uncounted: Vec<Uncounted>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    dev_servers: Vec<DevServerInTheRoom>,
    #[serde(skip)]
    margin_line: String,
    #[serde(skip)]
    now: Timestamp,
}

#[derive(Debug, Serialize)]
pub struct Uncounted {
    job: JobId,
    #[serde(flatten)]
    under: UnderAnotherRunner,
}

impl Uncounted {
    pub fn among(jobs: &Jobs<'_>) -> Result<Vec<Uncounted>, jobs::Error> {
        let uncounted = jobs.list(None)?.into_iter().filter_map(|job| {
            Some(Uncounted {
                job: job.id,
                under: jobs.under_another_runner(&job)?,
            })
        });
        Ok(uncounted.collect())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DevServerInTheRoom {
    pub server: String,
    pub checkout: PathBuf,
    pub job: JobId,
    pub name: JobName,
    pub holds: Memory,
}

impl DevServerInTheRoom {
    pub fn among(jobs: &Jobs<'_>, os: &dyn Os) -> Result<Vec<DevServerInTheRoom>, jobs::Error> {
        let running = lane::RunningDevServer::all_on_record(jobs)?;
        Ok(running
            .into_iter()
            .map(|running| DevServerInTheRoom {
                holds: running.memory_in_use(jobs, os),
                server: running.server,
                checkout: running.checkout,
                job: running.job.id,
                name: running.job.name,
            })
            .collect())
    }

    fn in_words(&self) -> String {
        format!("dev server {} of {}", self.server, self.checkout.display())
    }
}

fn tag_in_words(tag: Option<&str>) -> String {
    let Some(tag) = tag else {
        return String::from("-");
    };
    lane::dev_server_of_tag(tag)
        .map_or_else(|| tag.to_owned(), |server| format!("dev server {server}"))
}

#[derive(Debug, Serialize)]
struct SlotShown {
    #[serde(flatten)]
    slot: Slot,
    #[serde(skip_serializing_if = "Option::is_none")]
    capacity_ends: Option<EndsByItself>,
    in_line: usize,
}

impl RoomShown {
    fn holds_in_words(&self) -> impl Iterator<Item = String> {
        let of_a_slot = |slot: &Slot| {
            let in_words = |hold: &SlotHold| {
                let inside: Vec<&str> = hold.inside.iter().map(JobName::as_str).collect();
                let beside = if inside.is_empty() {
                    String::new()
                } else {
                    format!("; inside it: {}", inside.join(", "))
                };
                format!("{}: {} {}{beside}", slot.name, hold.job, hold.in_words())
            };
            slot.holds.iter().map(in_words).collect::<Vec<_>>()
        };
        self.slots
            .iter()
            .flat_map(move |shown| of_a_slot(&shown.slot))
    }

    pub fn new(
        room: Room,
        cores: Cores,
        admits: &Admits,
        queue: Result<Queue, String>,
        own_prefix: &str,
        now: Timestamp,
    ) -> RoomShown {
        let (mut queue, waiting_unread) = match queue {
            Ok(queue) => (queue, None),
            Err(why) => (Queue::default(), Some(why)),
        };
        queue.waiting = waiting_as_the_line_stands(queue.waiting, &room, own_prefix);
        let slots = room
            .slots
            .iter()
            .map(|slot| SlotShown {
                slot: slot.clone(),
                capacity_ends: room
                    .ends_by_itself(&Limit::Slot(slot.name.clone()))
                    .cloned(),
                in_line: room.waiting_for(&slot.name).len(),
            })
            .collect();
        RoomShown {
            admits_apart_in: admits.apart_in().map(str::to_owned),
            held_for_others: room.held_for_others(),
            margin: room.margin(),
            margin_asked_by: room.margin_asked_by().map(|promise| promise.name.clone()),
            margin_line: margin_in_words(&room),
            left: room.left_beside_what_checks_wait_for(),
            held_for_merge_checks: room.memory_held_for_checks(),
            reserve_ends: room.ends_by_itself(&Limit::MemoryReserve).cloned(),
            disk: room.disk,
            available: room.available,
            memory_pressure: room.memory_pressure,
            reserve: room.reserve,
            promised: room.promised,
            cores,
            slots,
            factory_of: BTreeMap::new(),
            uncounted: Vec::new(),
            dev_servers: Vec::new(),
            unseen: room.unseen,
            waiting: queue.waiting,
            refused: queue.refused,
            waiting_unread,
            waiting_may_have_ended: queue.may_have_ended.map(|unread| unread.why),
            now,
        }
    }

    pub fn naming(mut self, factory_of: BTreeMap<JobName, String>) -> RoomShown {
        self.factory_of = factory_of;
        self
    }

    pub fn with_dev_servers(mut self, dev_servers: Vec<DevServerInTheRoom>) -> RoomShown {
        self.dev_servers = dev_servers;
        self
    }

    fn whose_need(&self, promise: &Promise) -> String {
        self.dev_servers
            .iter()
            .find(|server| server.name == promise.name)
            .map_or_else(
                || tag_in_words(promise.tag.as_deref()),
                DevServerInTheRoom::in_words,
            )
    }

    pub fn leaving_out(mut self, uncounted: Vec<Uncounted>) -> RoomShown {
        self.uncounted = uncounted;
        self
    }
}

pub const WAITING_HEADING: &str = "waiting: this store's commands that wf is waiting to admit, each from its first refusal, with what it last said it waits for";
pub const REFUSED_HEADING: &str = "refused: this store's commands refused in the last five minutes and not started since, whose caller did not wait (wf job start --wait waits for room itself)";

fn margin_in_words(room: &Room) -> String {
    let Some(promise) = room.margin_asked_by() else {
        return String::from(
            "one margin for any running job outgrowing what it has shown: none, as no running job has shown its size yet",
        );
    };
    let shown = promise.expected.size;
    let margin = promise.expected.margin;
    let why = if margin == MARGIN_FLOOR && shown / 2 < MARGIN_FLOOR {
        format!(
            "the least ever kept, as the most any running job has shown is {}, by {}",
            bytes_in_words(shown),
            promise.name
        )
    } else {
        format!(
            "half the {} that {} has shown, the most any running job has shown",
            bytes_in_words(shown),
            promise.name
        )
    };
    format!(
        "one margin for any running job outgrowing what it has shown: {}, {why}",
        bytes_in_words(margin)
    )
}

fn left_in_words(left: Option<u64>, margin: u64) -> String {
    let floor = bytes_in_words(MARGIN_FLOOR);
    match left {
        None => String::from("left to admit into: nothing, while the available memory is unknown"),
        Some(left) if margin == 0 => format!(
            "left to admit into: {}, for a first run, which asks for no margin; a command run before asks for half its earlier peak and at least {floor}, and that comes out of this",
            bytes_in_words(left)
        ),
        Some(left) => format!(
            "left to admit into: {}, for a command whose own margin is within the {} above: a first run asks for none, a command run before for half its earlier peak and at least {floor}, and what a larger one asks over the {} comes out of this",
            bytes_in_words(left),
            bytes_in_words(margin),
            bytes_in_words(margin)
        ),
    }
}

fn why_counted(promise: &Promise) -> String {
    let basis = promise.expected.why();
    if promise.return_not_held == 0 {
        return basis;
    }
    format!(
        "{basis}; the {} it is below that is not held, as only the {RETURNS_HELD} settled jobs furthest below their own peaks have that held",
        bytes_in_words(promise.return_not_held)
    )
}

fn peak_in_words(promise: &Promise) -> String {
    match (promise.peak, promise.expected.own_peak_at_least) {
        (None, _) => String::from("-"),
        (Some(peak), None) => bytes_in_words(peak),
        (Some(peak), Some(_)) => format!("at least {}", bytes_in_words(peak)),
    }
}

pub(crate) fn memory_in_words(memory: &Memory) -> String {
    match memory {
        Memory::Known { bytes } => bytes_in_words(*bytes),
        Memory::Unknown { why } => format!("unknown ({why})"),
    }
}

fn cores_in_words(cores: &Cores) -> String {
    const PROMISES_NOTHING: &str = "wf promises nothing about cores, so no memory left to admit into does not mean the machine is in use";
    match cores {
        Cores::Known {
            count,
            load_one_minute,
        } => {
            let idle = (*count as f64 - load_one_minute).floor();
            let idle = if idle >= 1.0 {
                format!(", about {idle:.0} idle")
            } else {
                String::new()
            };
            format!(
                "cores: {count}, one-minute load {load_one_minute:.1}{idle}; {PROMISES_NOTHING}"
            )
        }
        Cores::Unknown { why } => format!("cores: unknown ({why}); {PROMISES_NOTHING}"),
    }
}

pub(crate) fn since_in_words(since: SignedDuration) -> String {
    let seconds = SignedDuration::from_secs(since.as_secs().max(0));
    format!("{seconds:#}")
}

fn places_in_words(places: &[PlaceFor]) -> String {
    if places.is_empty() {
        return String::from("-");
    }
    places
        .iter()
        .map(|PlaceFor { slot, place, of }| format!("{place} of {of} for {slot}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn with_its_end(
    value: String,
    ends: Option<&EndsByItself>,
    now: Timestamp,
    in_words: impl Fn(Option<u64>) -> String,
) -> String {
    match ends {
        Some(ends) => format!(
            "{value} {}",
            until_then_in_words(ends.until, now, &in_words(ends.then))
        ),
        None => value,
    }
}

fn capacity_in_words(capacity: Option<u64>) -> String {
    capacity.map_or_else(|| String::from("unset, admits all"), |c| c.to_string())
}

impl Render for RoomShown {
    fn human(&self) -> String {
        let reserve = |reserve: Option<u64>| bytes_in_words(reserve.unwrap_or_default());
        let mut lines = vec![
            format!("available: {}", memory_in_words(&self.available)),
            format!(
                "kept back for the rest of the machine: {}",
                with_its_end(
                    bytes_in_words(self.reserve),
                    self.reserve_ends.as_ref(),
                    self.now,
                    reserve
                )
            ),
        ];
        if let Some(dir) = &self.admits_apart_in {
            lines.insert(0, format!("this store's jobs are admitted apart from the machine's, as {ADMISSION_DIR_ENV} is {dir}: it counts only jobs admitted there, and no other factory on this machine counts them. That is for a test; a real factory leaves it unset"));
        }
        if let Some(unseen) = &self.unseen {
            lines.push(format!(
                "the jobs running on this machine cannot be read, so nothing is admitted: {unseen}"
            ));
        }
        if self.promised.is_empty() {
            lines.push(String::from(
                "no running job named the memory it needs, so none is held for one",
            ));
        } else {
            lines.push(format!(
                "held back for running jobs that named a need: {}",
                bytes_in_words(self.held_for_others)
            ));
            let mut rows = vec![[
                String::from("JOB"),
                String::from("ID"),
                String::from("TAG"),
                String::from("DECLARED"),
                String::from("HOLDS"),
                String::from("WITH FILES"),
                String::from("PEAK"),
                String::from("COUNTED ON"),
                String::from("HELD BACK"),
                String::from("WHY"),
            ]];
            for promise in &self.promised {
                rows.push([
                    promise.name.to_string(),
                    promise.ours.map_or_else(
                        || {
                            self.factory_of
                                .get(&promise.name)
                                .cloned()
                                .unwrap_or_else(|| String::from("another factory's"))
                        },
                        |id| id.to_string(),
                    ),
                    self.whose_need(promise),
                    bytes_in_words(promise.needed),
                    memory_in_words(&promise.held),
                    memory_in_words(&promise.with_files.in_use),
                    peak_in_words(promise),
                    bytes_in_words(promise.expected.size),
                    bytes_in_words(promise.held_back),
                    why_counted(promise),
                ]);
            }
            lines.push(table(&rows));
        }
        for Uncounted { job, under } in &self.uncounted {
            lines.push(format!("job {job} is not counted here: {under}"));
        }
        for server in &self.dev_servers {
            lines.push(format!(
                "{}, job {}, holds {}",
                server.in_words(),
                server.job,
                memory_in_words(&server.holds)
            ));
        }
        lines.push(self.margin_line.clone());
        for held in &self.held_for_merge_checks {
            lines.push(format!(
                "held for a merge check that waits for memory, before every other job: {held} ({})",
                since_in_words(self.now.duration_since(held.since))
            ));
        }
        lines.push(left_in_words(self.left, self.margin));
        if let Some(pressure) = self.memory_pressure {
            let effect = if pressure.is_high() {
                ", so jobs that declare a memory need cannot start"
            } else {
                ""
            };
            lines.push(format!("memory pressure: {pressure}{effect}"));
        }
        lines.push(self.disk.to_string());
        lines.push(cores_in_words(&self.cores));
        if let Some(why) = &self.waiting_unread {
            lines.push(format!("which commands wait for room is unknown: {why}"));
        }
        if !self.waiting.is_empty() {
            lines.push(String::from(WAITING_HEADING));
            if let Some(why) = &self.waiting_may_have_ended {
                lines.push(format!(
                    "whether each of these commands still runs is unknown, so one that ended may be among them: {why}"
                ));
            }
            let mut rows = vec![[
                String::from("COMMAND"),
                String::from("DIR"),
                String::from("TAG"),
                String::from("WAITING SINCE"),
                String::from("FOR"),
                String::from("SAID"),
                String::from("IN LINE"),
                String::from("WAITS FOR"),
            ]];
            for waiting in &self.waiting {
                rows.push([
                    waiting.argv.clone(),
                    waiting.dir.clone(),
                    tag_in_words(waiting.tag.as_deref()),
                    waiting.since.strftime("%Y-%m-%d %H:%M:%S UTC").to_string(),
                    since_in_words(self.now.duration_since(waiting.since)),
                    format!(
                        "{} ago",
                        since_in_words(self.now.duration_since(waiting.last_heard))
                    ),
                    places_in_words(&waiting.in_line),
                    waiting.why.clone(),
                ]);
            }
            lines.push(table(&rows));
        }
        if !self.refused.is_empty() {
            lines.push(String::from(REFUSED_HEADING));
            let mut rows = vec![[
                String::from("COMMAND"),
                String::from("DIR"),
                String::from("TAG"),
                String::from("REFUSALS"),
                String::from("LAST"),
                String::from("WHY"),
            ]];
            for refused in &self.refused {
                rows.push([
                    refused.argv.clone(),
                    refused.dir.clone(),
                    tag_in_words(refused.tag.as_deref()),
                    refused.refusals.to_string(),
                    format!(
                        "{} ago",
                        since_in_words(self.now.duration_since(refused.last_refused))
                    ),
                    refused.why.clone(),
                ]);
            }
            lines.push(table(&rows));
        }
        if self.slots.is_empty() {
            lines.push(String::from(
                "no slot has a capacity on this machine, and no running job takes one",
            ));
        } else {
            let mut rows = vec![[
                String::from("SLOT"),
                String::from("CAPACITY"),
                String::from("TAKEN BY"),
                String::from("IN LINE"),
            ]];
            for SlotShown {
                slot,
                capacity_ends,
                in_line,
            } in &self.slots
            {
                let holders: Vec<String> = slot
                    .held_by
                    .iter()
                    .map(|job| match self.factory_of.get(job) {
                        Some(factory) => format!("{job} ({factory})"),
                        None => job.to_string(),
                    })
                    .collect();
                rows.push([
                    slot.name.clone(),
                    with_its_end(
                        capacity_in_words(slot.capacity.map(u64::from)),
                        capacity_ends.as_ref(),
                        self.now,
                        capacity_in_words,
                    ),
                    if holders.is_empty() {
                        String::from("-")
                    } else {
                        holders.join(", ")
                    },
                    in_line.to_string(),
                ]);
            }
            lines.push(table(&rows));
            lines.extend(self.holds_in_words());
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use jiff::{SignedDuration, Timestamp};
    use jobs::{DEFAULT_MEMORY_SETTLE, JobId, Promise, Room, Slot};
    use os::{
        Admits, Cores, EarlierPeak, HeldPeak, JobName, ListedProcess, Memory, MemoryHeld, Promised,
        SaidInLine, Ticket, WithFiles,
    };

    use serde_json::json;
    use test_services::FakeProcesses;

    use super::{
        Queue, Refused, RoomShown, Waiting, named_elsewhere, refused_among, still_running,
        waiting_among,
    };
    use crate::output::Render;

    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;

    fn in_line_for_heavy(wait: &str, asked_at: Timestamp) -> Ticket {
        Ticket {
            wait: JobName::new(wait).unwrap(),
            asker: None,
            merge_check: false,
            asked_at,
            heard_at: asked_at,
            resting: false,
            slots: vec![String::from("heavy")],
            memory_needed: Some(4 * GIB),
            memory_earlier_peak: None,
            memory_reserve: 3 * GIB,
            disk_refuses: false,
            memory_held: None,
            said: None,
        }
    }

    #[test]
    fn a_job_of_a_factory_this_one_knows_is_named_and_the_names_are_asked_for_only_then() {
        let job = |name: &str| JobName::new(name).unwrap();
        let room = |held_by: Vec<JobName>| Room {
            memory_pressure: None,
            memory_limit: None,
            disk: os::Disk {
                free: 100 * GIB,
                total: 900 * GIB,
            }
            .into(),
            available: Memory::Known { bytes: 16 * GIB },
            reserve: 0,
            promised: Vec::new(),
            in_use_by_jobs: 0,
            slots: vec![Slot {
                name: String::from("full-check"),
                capacity: Some(3),
                held_by,
                holds: Vec::new(),
            }],
            line: Vec::new(),
            unseen: None,
            end_by_themselves: Vec::new(),
        };
        let not_asked = || -> BTreeMap<String, String> { panic!("no other factory's job runs") };
        assert!(named_elsewhere(&room(vec![job("wf-1-4")]), "wf-1-", Some(not_asked)).is_empty());

        let busy = room(vec![job("wf-1-4"), job("wf-2-7"), job("wf-3-9")]);
        let known = || BTreeMap::from([(String::from("wf-2-"), String::from("trial made-up"))]);
        let elsewhere = named_elsewhere(&busy, "wf-1-", Some(known));
        assert_eq!(
            elsewhere,
            BTreeMap::from([(job("wf-2-7"), String::from("trial made-up"))])
        );
        let cores = Cores::Unknown {
            why: String::from("made up"),
        };
        let now = Timestamp::UNIX_EPOCH;
        let admits = Admits::WithTheMachine;
        let shown = RoomShown::new(busy, cores, &admits, Ok(Queue::default()), "wf-1-", now)
            .naming(elsewhere)
            .human();
        assert!(
            shown.contains("wf-1-4, wf-2-7 (trial made-up), wf-3-9"),
            "{shown}"
        );
    }

    #[test]
    fn job_room_shows_memory_pressure_only_for_a_runner_that_reports_it() {
        use os::{MemoryPressure, Os};

        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let os = test_services::Scripted::new();
        os.set_available(Memory::Known { bytes: 9 * GIB });
        let jobs = jobs::Jobs::new(&mut store, &os);
        let now = Timestamp::UNIX_EPOCH;
        let show = || {
            RoomShown::new(
                jobs.room(now).unwrap(),
                os.cores(),
                os.admits(),
                Ok(Queue::default()),
                "wf-1-",
                now,
            )
        };
        assert_eq!(os::Systemd::new().memory_pressure(), None);
        let without = show();
        assert!(!without.human().contains("memory pressure"));
        assert!(json!(without).get("memory_pressure").is_none());
        for (level, name) in [
            (MemoryPressure::Warning, "warning"),
            (MemoryPressure::Critical, "critical"),
            (MemoryPressure::Unknown, "unknown"),
            (MemoryPressure::Normal, "normal"),
        ] {
            os.set_memory_pressure(level);
            let shown = show();
            let human = shown.human();
            assert!(
                human.contains(&format!("memory pressure: {name}")),
                "{human}"
            );
            assert_eq!(
                human.contains("cannot start"),
                matches!(name, "warning" | "critical"),
                "{human}"
            );
            assert_eq!(json!(shown)["memory_pressure"], name);
        }
    }

    #[test]
    fn room_shows_each_running_need_what_it_holds_back_and_why_the_one_margin_the_cores_who_waits_and_who_holds_each_slot()
     {
        let launched = Timestamp::from_second(1_800_000_000).unwrap();
        let now = launched + SignedDuration::from_mins(5);
        let promise = |id: i64,
                       tag: &str,
                       needed: u64,
                       held: Memory,
                       seen: (Option<u64>, Option<u64>, Option<Timestamp>)| {
            let (peak, earlier_peak, launched_at) = seen;
            let service = Promised {
                slot_use: Default::default(),
                name: JobName::new(format!("wf-1-{id}")).unwrap(),
                started: true,
                memory_needed: Some(needed),
                slots: Vec::new(),
                with_files: WithFiles {
                    in_use: match held {
                        Memory::Known { bytes } => Memory::Known { bytes: 4 * bytes },
                        Memory::Unknown { .. } => held.clone(),
                    },
                    peak: peak.map(|peak| 4 * peak),
                },
                held,
                held_unread: None,
                peak: peak.map(|bytes| HeldPeak {
                    bytes,
                    read_at: now,
                    had_gap: false,
                }),
                earlier_peak: earlier_peak.map(|bytes| EarlierPeak {
                    bytes,
                    counts_files: false,
                }),
                earlier_curve: None,
                launched_at,
            };
            Promise {
                ours: (id != 9).then_some(JobId(id)),
                tag: Some(tag.to_owned()),
                ..Promise::of(&service, needed, now, DEFAULT_MEMORY_SETTLE)
            }
        };
        let room = Room {
            memory_pressure: None,
            memory_limit: None,
            disk: os::Disk {
                free: 14 * GIB,
                total: 900 * GIB,
            }
            .into(),
            available: Memory::Known { bytes: 16 * GIB },
            reserve: 3 * GIB,
            promised: vec![
                promise(
                    4,
                    "t1.a1.s3",
                    10 * GIB,
                    Memory::Known { bytes: GIB },
                    (Some(2 * GIB), None, Some(launched)),
                ),
                promise(
                    7,
                    "t2.a1.s5",
                    2 * GIB,
                    Memory::Unknown {
                        why: String::from("not started"),
                    },
                    (None, None, Some(launched)),
                ),
                promise(
                    8,
                    "t3.a1.s1",
                    4 * GIB,
                    Memory::Known { bytes: 100 * MIB },
                    (None, Some(GIB), Some(now)),
                ),
                promise(
                    9,
                    "t5.a2.s1",
                    GIB,
                    Memory::Known { bytes: 200 * MIB },
                    (None, None, Some(now - SignedDuration::from_secs(30))),
                ),
                promise(
                    11,
                    "t6.a1.s1",
                    GIB,
                    Memory::Known { bytes: 200 * MIB },
                    (None, None, None),
                ),
            ],
            in_use_by_jobs: 0,
            slots: vec![
                Slot {
                    name: String::from("heavy"),
                    capacity: Some(2),
                    held_by: vec![JobName::new("wf-1-4").unwrap()],
                    holds: Vec::new(),
                },
                Slot {
                    name: String::from("gpu"),
                    capacity: None,
                    held_by: Vec::new(),
                    holds: Vec::new(),
                },
            ],
            line: vec![
                in_line_for_heavy("77-1799999000000-0", now - SignedDuration::from_mins(20)),
                in_line_for_heavy("4242-1800000000000-0", now - SignedDuration::from_mins(12)),
            ],
            unseen: None,
            end_by_themselves: Vec::new(),
        };
        let cores = Cores::Known {
            count: 24,
            load_one_minute: 10.5,
        };
        let queue = Queue {
            waiting: vec![Waiting {
                wait: String::from("4242-1800000000000-0"),
                argv: String::from(r#"["fan", "part-7"]"#),
                dir: String::from("/work/a"),
                tag: None,
                since: now - SignedDuration::from_mins(12),
                last_heard: now - SignedDuration::from_mins(2),
                pid: Some(4242),
                why: String::from("it needs 4.0 GiB free, and 2.5 GiB is left to admit into"),
                in_line: Vec::new(),
                said_in_line: true,
            }],
            refused: vec![Refused {
                argv: String::from(r#"["fan", "part-9"]"#),
                dir: String::from("/work/b"),
                tag: Some(String::from("t9.a1.s1")),
                first_refused: now - SignedDuration::from_mins(4),
                last_refused: now - SignedDuration::from_secs(20),
                refusals: 15,
                why: String::from("it needs 4.0 GiB free, and 2.5 GiB is left to admit into"),
            }],
            may_have_ended: None,
        };
        assert_eq!(
            RoomShown::new(
                room,
                cores,
                &Admits::WithTheMachine,
                Ok(queue),
                "wf-1-",
                now
            )
            .human(),
            r#"available: 16.0 GiB
kept back for the rest of the machine: 3.0 GiB
held back for running jobs that named a need: 5.5 GiB
JOB      ID                 TAG       DECLARED  HOLDS                  WITH FILES             PEAK              COUNTED ON  HELD BACK  WHY
wf-1-4   4                  t1.a1.s3  10.0 GiB  1.0 GiB                4.0 GiB                2.0 GiB           2.0 GiB     1.0 GiB    it has peaked at 2.0 GiB
wf-1-7   7                  t2.a1.s5  2.0 GiB   unknown (not started)  unknown (not started)  -                 2.0 GiB     2.0 GiB    its memory cannot be read, so its declared need: not started
wf-1-8   8                  t3.a1.s1  4.0 GiB   100 MiB                400 MiB                100 MiB           1.0 GiB     924 MiB    earlier runs of its command peaked at 1.0 GiB
wf-1-9   another factory's  t5.a2.s1  1.0 GiB   200 MiB                800 MiB                at least 200 MiB  1.0 GiB     824 MiB    settling until 2027-01-15 08:06:30 UTC, so its declared need (its own peak is at least 200 MiB and may be higher, as it was not read at least every 10s since its launch)
wf-1-11  11                 t6.a1.s1  1.0 GiB   200 MiB                800 MiB                at least 200 MiB  1.0 GiB     824 MiB    started by a wf that records no launch time, so its declared need (its own peak is at least 200 MiB and may be higher, as it was not read at least every 10s since its launch)
one margin for any running job outgrowing what it has shown: 1.0 GiB, half the 2.0 GiB that wf-1-4 has shown, the most any running job has shown
left to admit into: 6.4 GiB, for a command whose own margin is within the 1.0 GiB above: a first run asks for none, a command run before for half its earlier peak and at least 512 MiB, and what a larger one asks over the 1.0 GiB comes out of this
disk at the state directory: 14.0 GiB free of 900.0 GiB, below the 20.0 GiB warning floor
cores: 24, one-minute load 10.5, about 13 idle; wf promises nothing about cores, so no memory left to admit into does not mean the machine is in use
waiting: this store's commands that wf is waiting to admit, each from its first refusal, with what it last said it waits for
COMMAND            DIR      TAG  WAITING SINCE            FOR  SAID    IN LINE           WAITS FOR
["fan", "part-7"]  /work/a  -    2027-01-15 07:53:00 UTC  12m  2m ago  2 of 2 for heavy  it needs 4.0 GiB free, and 2.5 GiB is left to admit into
refused: this store's commands refused in the last five minutes and not started since, whose caller did not wait (wf job start --wait waits for room itself)
COMMAND            DIR      TAG       REFUSALS  LAST     WHY
["fan", "part-9"]  /work/b  t9.a1.s1  15        20s ago  it needs 4.0 GiB free, and 2.5 GiB is left to admit into
SLOT   CAPACITY           TAKEN BY  IN LINE
heavy  2                  wf-1-4    2
gpu    unset, admits all  -         0"#
        );
    }

    #[test]
    fn memory_held_for_a_merge_check_is_shown_with_its_command_and_since_when_and_is_not_left_for_others()
     {
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        let since = now - SignedDuration::from_secs(190);
        let room = Room {
            memory_pressure: None,
            memory_limit: None,
            disk: os::Disk {
                free: 90 * GIB,
                total: 900 * GIB,
            }
            .into(),
            available: Memory::Known { bytes: 9 * GIB },
            reserve: 3 * GIB,
            promised: Vec::new(),
            in_use_by_jobs: 0,
            slots: Vec::new(),
            line: vec![Ticket {
                merge_check: true,
                slots: Vec::new(),
                memory_held: Some(MemoryHeld {
                    since,
                    factory: String::from("wf-0a1b2c3d-"),
                    command: vec![String::from("cargo"), String::from("check")],
                    dir: "/work/stack".into(),
                }),
                memory_needed: Some(8 * GIB),
                ..in_line_for_heavy("77-1799999000000-0", since)
            }],
            unseen: None,
            end_by_themselves: Vec::new(),
        };
        let shown = RoomShown::new(
            room,
            Cores::Known {
                count: 24,
                load_one_minute: 10.5,
            },
            &Admits::WithTheMachine,
            Ok(Queue::default()),
            "wf-1-",
            now,
        );
        let human = shown.human();
        assert!(
            human.contains("held for a merge check that waits for memory, before every other job: 8.0 GiB for [\"cargo\", \"check\"] in /work/stack, since 2027-01-15 07:56:50 UTC (3m 10s)\nleft to admit into: 0 MiB"),
            "{human}"
        );
        let json = serde_json::to_value(&shown).unwrap();
        assert_eq!(json["held_for_merge_checks"][0]["size"], json!(8 * GIB));
    }

    #[test]
    fn a_job_whose_control_group_cannot_be_read_is_shown_with_its_files_and_why() {
        let launched = Timestamp::from_second(1_800_000_000).unwrap();
        let service = Promised {
            slot_use: Default::default(),
            name: JobName::new("wf-1-1").unwrap(),
            started: true,
            memory_needed: Some(GIB),
            slots: Vec::new(),
            held: Memory::Known { bytes: 4 * GIB },
            held_unread: Some(String::from("cannot read memory.stat")),
            peak: None,
            with_files: WithFiles {
                in_use: Memory::Known { bytes: 4 * GIB },
                peak: Some(5 * GIB),
            },
            earlier_peak: None,
            earlier_curve: None,
            launched_at: Some(launched),
        };
        let now = launched + SignedDuration::from_mins(5);
        let room = Room {
            memory_pressure: None,
            memory_limit: None,
            disk: os::Disk {
                free: 90 * GIB,
                total: 900 * GIB,
            }
            .into(),
            available: Memory::Known { bytes: 16 * GIB },
            reserve: 3 * GIB,
            promised: vec![Promise::of(&service, GIB, now, DEFAULT_MEMORY_SETTLE)],
            in_use_by_jobs: 0,
            slots: Vec::new(),
            line: Vec::new(),
            unseen: None,
            end_by_themselves: Vec::new(),
        };
        let cores = Cores::Known {
            count: 24,
            load_one_minute: 10.5,
        };
        let queue = Ok(Queue::default());
        let shown =
            RoomShown::new(room, cores, &Admits::WithTheMachine, queue, "wf-1-", now).human();
        assert!(
            shown.contains("1.0 GiB    it has peaked at 5.0 GiB (the files the system keeps in memory for it are counted too, as what it holds without them cannot be read: cannot read memory.stat)"),
            "{shown}"
        );
    }

    #[test]
    fn a_job_whose_return_to_its_peak_is_not_held_says_how_much_and_why() {
        let launched = Timestamp::from_second(1_800_000_000).unwrap();
        let service = |id: i64| Promised {
            slot_use: Default::default(),
            name: JobName::new(format!("wf-1-{id}")).unwrap(),
            started: true,
            memory_needed: Some(GIB),
            slots: Vec::new(),
            held: Memory::Known { bytes: GIB },
            held_unread: None,
            peak: Some(HeldPeak {
                bytes: 3 * GIB,
                read_at: Timestamp::MAX,
                had_gap: false,
            }),
            with_files: WithFiles {
                in_use: Memory::Known { bytes: GIB },
                peak: Some(3 * GIB),
            },
            earlier_peak: None,
            earlier_curve: None,
            launched_at: Some(launched),
        };
        let now = launched + SignedDuration::from_mins(5);
        let room = Room {
            memory_pressure: None,
            memory_limit: None,
            disk: os::Disk {
                free: 90 * GIB,
                total: 900 * GIB,
            }
            .into(),
            available: Memory::Known { bytes: 16 * GIB },
            reserve: 3 * GIB,
            promised: (1..=3)
                .map(|id| Promise::of(&service(id), GIB, now, DEFAULT_MEMORY_SETTLE))
                .collect(),
            in_use_by_jobs: 0,
            slots: Vec::new(),
            line: Vec::new(),
            unseen: None,
            end_by_themselves: Vec::new(),
        }
        .holding_only_the_largest_returns();
        let cores = Cores::Known {
            count: 24,
            load_one_minute: 10.5,
        };
        let shown = RoomShown::new(
            room,
            cores,
            &Admits::WithTheMachine,
            Ok(Queue::default()),
            "wf-1-",
            now,
        )
        .human();
        assert!(
            shown.contains("held back for running jobs that named a need: 4.0 GiB"),
            "{shown}"
        );
        assert!(
            shown.contains("0 MiB      it has peaked at 3.0 GiB; the 2.0 GiB it is below that is not held, as only the 2 settled jobs furthest below their own peaks have that held"),
            "{shown}"
        );
    }

    fn logged(id: i64, second: i64, name: &str, fields: serde_json::Value) -> logdb::EventRow {
        logdb::EventRow {
            id,
            at_micros: (1_800_000_000 + second) * 1_000_000,
            level: String::from("INFO"),
            target: String::from("jobs"),
            name: name.to_owned(),
            span: None,
            invocation: String::from("one"),
            fields,
        }
    }

    fn beat(id: i64, second: i64, wait: &str, dir: &str, waited_ms: i64) -> logdb::EventRow {
        logged(
            id,
            second,
            jobs::WAITS_FOR_ROOM_EVENT,
            json!({
                "wait": wait,
                "pid": 7,
                "argv": r#"["fan", "part"]"#,
                "dir": dir,
                "waited_ms": waited_ms,
                "why": "no room: it needs 4.0 GiB free",
            }),
        )
    }

    #[test]
    fn a_job_that_takes_or_leaves_its_place_between_two_steps_is_waiting_and_in_line_or_neither() {
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        let of_factory = |wait: &str, factory: &str| Ticket {
            said: Some(SaidInLine {
                factory: factory.to_owned(),
                pid: 7,
                argv: String::from(r#"["fan", "part"]"#),
                dir: String::from("/work"),
                tag: None,
                since: now,
                why: String::from("no room: the slot heavy is full"),
            }),
            ..in_line_for_heavy(wait, now)
        };
        let shown = |line: Vec<Ticket>, logged: &[logdb::EventRow], unseen: Option<&str>| {
            let room = Room {
                memory_pressure: None,
                memory_limit: None,
                disk: os::Disk {
                    free: 90 * GIB,
                    total: 900 * GIB,
                }
                .into(),
                available: Memory::Known { bytes: 16 * GIB },
                reserve: 0,
                promised: Vec::new(),
                in_use_by_jobs: 0,
                slots: vec![Slot {
                    name: String::from("heavy"),
                    capacity: Some(1),
                    held_by: vec![JobName::new("wf-1-4").unwrap()],
                    holds: Vec::new(),
                }],
                line,
                unseen: unseen.map(str::to_owned),
                end_by_themselves: Vec::new(),
            };
            let cores = Cores::Unknown {
                why: String::from("made up"),
            };
            let queue = Queue {
                waiting: waiting_among(logged, &[]),
                ..Queue::default()
            };
            let admits = Admits::WithTheMachine;
            let shown = RoomShown::new(room, cores, &admits, Ok(queue), "wf-1-", now);
            let waiting = waits(&shown.waiting).join(" ");
            (waiting, shown.slots[0].in_line)
        };
        let both = (String::from("a"), 1);
        let neither = (String::new(), 0);
        let said_in = |in_line: bool| {
            let mut beat = beat(1, 0, "a", "/work", 0);
            beat.fields["in_line"] = json!(in_line);
            [beat]
        };
        let own = || vec![of_factory("a", "wf-1-")];

        assert_eq!(shown(own(), &[], None), both, "placed, not yet logged");
        assert_eq!(shown(own(), &said_in(true), None), both);
        assert_eq!(
            shown(Vec::new(), &said_in(true), None),
            neither,
            "it had its turn, which is not yet logged"
        );

        let listed_alone = (String::from("a"), 0);
        assert_eq!(
            shown(Vec::new(), &said_in(false), None),
            listed_alone,
            "a job that waits for memory alone is in no line"
        );
        assert_eq!(
            shown(Vec::new(), &said_in(true), Some("the line is unread")),
            listed_alone
        );
        let others = vec![of_factory("b", "wf-2-")];
        assert_eq!(shown(others, &[], None), (String::new(), 1));
    }

    fn waits(waiting: &[Waiting]) -> Vec<&str> {
        waiting.iter().map(|seen| seen.wait.as_str()).collect()
    }

    #[test]
    fn two_waits_for_one_command_are_two_rows_each_from_its_own_first_refusal() {
        let beats = [
            beat(1, 0, "a", "/work/a", 0),
            beat(2, 30, "b", "/work/b", 0),
            beat(3, 600, "a", "/work/a", 600_000),
        ];
        let waiting = waiting_among(&beats, &[]);
        assert_eq!(waits(&waiting), ["a", "b"]);
        assert_eq!(
            waiting[0].since,
            Timestamp::from_second(1_800_000_000).unwrap()
        );
        assert_eq!(
            waiting[0].last_heard,
            Timestamp::from_second(1_800_000_600).unwrap()
        );
        assert_eq!(waiting[0].dir, "/work/a");
        assert_eq!(waiting[1].dir, "/work/b");
        assert_eq!(waiting[0].why, "it needs 4.0 GiB free");
    }

    #[test]
    fn a_wait_that_found_room_or_left_is_gone_and_one_for_the_same_command_still_waits() {
        let beats = [
            beat(1, 0, "a", "/work", 0),
            beat(2, 1, "b", "/work", 0),
            beat(3, 2, "c", "/work", 0),
        ];
        let over = [
            logged(
                4,
                20,
                jobs::FOUND_ROOM_EVENT,
                json!({ "wait": "a", "id": 3 }),
            ),
            logged(5, 21, jobs::LEFT_WITHOUT_ROOM_EVENT, json!({ "wait": "c" })),
        ];
        assert_eq!(waits(&waiting_among(&beats, &over)), ["b"]);
    }

    #[test]
    fn a_row_from_a_build_that_named_no_wait_is_no_row_of_the_list() {
        let unnamed = logged(
            1,
            0,
            jobs::WAITS_FOR_ROOM_EVENT,
            json!({ "unit": 4, "needed": 1, "waited_ms": "0", "why": "no room: full" }),
        );
        assert!(waiting_among(&[unnamed], &[]).is_empty());
    }

    #[test]
    fn a_wait_whose_process_ended_or_whose_pid_a_later_process_took_no_longer_waits() {
        let last_heard = Timestamp::from_second(1_800_000_600).unwrap();
        let beats = [
            beat(1, 0, "a", "/work", 0),
            beat(2, 600, "a", "/work", 600_000),
        ];
        let logged = waiting_among(&beats, &[]);
        let hour = SignedDuration::from_hours(1);
        let its_own = FakeProcesses::one(7, last_heard - hour);
        let still = |listed: Vec<ListedProcess>| {
            let running = still_running(&logged, &FakeProcesses::listing(listed)).unwrap();
            waits(&running).join(" ")
        };
        assert_eq!(still(vec![its_own.clone()]), "a");
        assert_eq!(still(vec![FakeProcesses::one(8, last_heard - hour)]), "");
        let a_later_one = FakeProcesses::one(7, last_heard + SignedDuration::from_mins(1));
        assert_eq!(still(vec![a_later_one]), "");
        let not_reaped = ListedProcess {
            ended: true,
            ..its_own
        };
        assert_eq!(still(vec![not_reaped]), "");
    }

    #[test]
    fn a_wait_stays_with_the_reason_while_the_processes_cannot_be_listed() {
        let logged = waiting_among(&[beat(1, 0, "a", "/work", 0)], &[]);
        let unread = FakeProcesses::unread("ps exited with 1: no access");
        let queue = Queue::of(logged, Vec::new(), &unread);
        let room = Room {
            memory_pressure: None,
            memory_limit: None,
            disk: os::Disk {
                free: 90 * GIB,
                total: 900 * GIB,
            }
            .into(),
            available: Memory::Known { bytes: 16 * GIB },
            reserve: 0,
            promised: Vec::new(),
            in_use_by_jobs: 0,
            slots: Vec::new(),
            line: Vec::new(),
            unseen: None,
            end_by_themselves: Vec::new(),
        };
        let cores = Cores::Unknown {
            why: String::from("made up"),
        };
        let now = Timestamp::from_second(1_800_000_060).unwrap();
        let shown = RoomShown::new(
            room,
            cores,
            &Admits::WithTheMachine,
            Ok(queue),
            "wf-1-",
            now,
        );
        assert_eq!(waits(&shown.waiting), ["a"]);
        let why = "ps exited with 1: no access";
        assert_eq!(json!(shown)["waiting_may_have_ended"], why);
        let human = shown.human();
        assert!(
            human.contains(&format!(
                "still runs is unknown, so one that ended may be among them: {why}"
            )),
            "{human}"
        );
    }

    fn refusal(id: i64, second: i64, dir: &str, tag: Option<&str>) -> logdb::EventRow {
        logged(
            id,
            second,
            jobs::REFUSED_EVENT,
            json!({ "argv": r#"["fan", "part"]"#, "dir": dir, "tag": tag, "why": "no room: full" }),
        )
    }

    #[test]
    fn refusals_are_told_apart_by_command_dir_and_tag_and_cleared_only_by_a_start_of_the_same() {
        let refusals = [
            refusal(1, 0, "/work/a", None),
            refusal(2, 15, "/work/a", None),
            refusal(3, 16, "/work/b", None),
            refusal(4, 17, "/work/a", Some("t1")),
            refusal(6, 40, "/work/b", None),
        ];
        let launches = [logged(
            5,
            30,
            jobs::LAUNCHED_EVENT,
            json!({ "argv": r#"["fan", "part"]"#, "dir": "/work/a", "id": 9 }),
        )];
        let refused = refused_among(&refusals, &launches);
        let seen: Vec<(&str, Option<&str>, u32)> = refused
            .iter()
            .map(|seen| (seen.dir.as_str(), seen.tag.as_deref(), seen.refusals))
            .collect();
        assert_eq!(seen, [("/work/b", None, 2), ("/work/a", Some("t1"), 1)]);
        assert_eq!(refused[0].why, "full");
    }

    #[test]
    fn a_log_of_whole_commands_and_one_of_cut_commands_name_the_same_waits_and_refusals() {
        let command = |ending: &str| {
            let prompt = format!("{}{ending}", "Greet the world. ".repeat(4_000));
            vec![String::from("claude"), prompt]
        };
        let whole = |command: &[String]| format!("{command:?}");
        let answers = |argv: &dyn Fn(&[String]) -> String| {
            let event = |id: i64, name: &str, ending: &str| {
                let fields = json!({
                    "argv": argv(&command(ending)), "dir": "/work", "wait": ending, "pid": 7,
                    "waited_ms": 0, "why": "no room: full",
                });
                logged(id, id, name, fields)
            };
            let refusals = ["one", "two", "two"]
                .iter()
                .zip(1..)
                .map(|(ending, id)| event(id, jobs::REFUSED_EVENT, ending))
                .collect::<Vec<_>>();
            let launches = [event(4, jobs::LAUNCHED_EVENT, "one")];
            let beats = ["one", "two"].map(|ending| event(5, jobs::WAITS_FOR_ROOM_EVENT, ending));
            let over = [event(6, jobs::FOUND_ROOM_EVENT, "one")];
            let mut refused = refused_among(&refusals, &launches);
            let mut waiting = waiting_among(&beats, &over);
            assert_eq!((refused.len(), waiting.len()), (1, 1));
            for shown in [&mut refused[0].argv, &mut waiting[0].argv] {
                assert_eq!(*shown, argv(&command("two")));
                shown.clear();
            }
            (refused, waiting)
        };
        assert_eq!(answers(&whole), answers(&os::logged_argv));
    }
}
