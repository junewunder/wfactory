use std::collections::BTreeMap;
use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use jobs::{MARGIN_FLOOR, Promise, Room, Slot, bytes_in_words};
use os::{Cores, JobName, Memory};
use serde::Serialize;
use serde_json::Value;

use crate::commands::table;
use crate::logging::log_path;
use crate::output::Render;

pub const REFUSED_EVENT: &str = "job.refused";
pub const LAUNCHED_EVENT: &str = "job.launched";
pub const STILL_WAITING: SignedDuration = SignedDuration::from_mins(5);
pub const WAIT_LOOKED_BACK: SignedDuration = SignedDuration::from_hours(24);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Waiting {
    pub argv: String,
    pub first_refused: Timestamp,
    pub last_refused: Timestamp,
    pub refusals: u32,
    pub why: String,
}

pub fn still_waiting(waiting: Vec<Waiting>, now: Timestamp) -> Vec<Waiting> {
    waiting
        .into_iter()
        .filter(|seen| now.duration_since(seen.last_refused) <= STILL_WAITING)
        .collect()
}

pub fn waiting_in_log(state_dir: &Path, now: Timestamp) -> Result<Vec<Waiting>, String> {
    let log = log_path(state_dir);
    if !log.exists() {
        return Ok(Vec::new());
    }
    let unread = |error: logdb::Error| format!("cannot read the log at {}: {error}", log.display());
    let reader = logdb::Reader::open(&log, None).map_err(unread)?;
    let named_since = |name: &str, age: SignedDuration| logdb::Filter {
        name: Some(name.to_owned()),
        since_micros: Some(now.as_microsecond().saturating_sub(age.as_micros() as i64)),
        limit: u32::MAX,
        ..logdb::Filter::default()
    };
    let lately = reader
        .events(&named_since(REFUSED_EVENT, STILL_WAITING))
        .map_err(unread)?;
    if lately.is_empty() {
        return Ok(Vec::new());
    }
    let mut events = reader
        .events(&named_since(REFUSED_EVENT, WAIT_LOOKED_BACK))
        .map_err(unread)?;
    events.extend(
        reader
            .events(&named_since(LAUNCHED_EVENT, WAIT_LOOKED_BACK))
            .map_err(unread)?,
    );
    events.sort_by_key(|event| (event.at_micros, event.id));
    let mut waiting: BTreeMap<String, Waiting> = BTreeMap::new();
    for event in events {
        let Some(argv) = event.fields.get("argv").and_then(Value::as_str) else {
            continue;
        };
        if event.name == LAUNCHED_EVENT {
            waiting.remove(argv);
            continue;
        }
        let at = Timestamp::from_microsecond(event.at_micros).unwrap_or(Timestamp::UNIX_EPOCH);
        let why = event
            .fields
            .get("why")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let why = why.strip_prefix("no room: ").unwrap_or(why).to_owned();
        waiting
            .entry(argv.to_owned())
            .and_modify(|seen| {
                seen.last_refused = at;
                seen.refusals += 1;
                seen.why.clone_from(&why);
            })
            .or_insert_with(|| Waiting {
                argv: argv.to_owned(),
                first_refused: at,
                last_refused: at,
                refusals: 1,
                why: why.clone(),
            });
    }
    let mut waiting: Vec<Waiting> = waiting.into_values().collect();
    waiting.sort_by_key(|seen| seen.first_refused);
    Ok(still_waiting(waiting, now))
}

#[derive(Debug, Serialize)]
pub struct RoomShown {
    available: Memory,
    reserve: u64,
    promised: Vec<Promise>,
    held_for_others: u64,
    margin: u64,
    margin_asked_by: Option<JobName>,
    left: Option<u64>,
    cores: Cores,
    slots: Vec<Slot>,
    unseen: Option<String>,
    waiting: Vec<Waiting>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting_unread: Option<String>,
    #[serde(skip)]
    margin_line: String,
    #[serde(skip)]
    now: Timestamp,
}

impl RoomShown {
    pub fn new(
        room: Room,
        cores: Cores,
        waiting: Result<Vec<Waiting>, String>,
        now: Timestamp,
    ) -> RoomShown {
        let (waiting, waiting_unread) = match waiting {
            Ok(waiting) => (waiting, None),
            Err(why) => (Vec::new(), Some(why)),
        };
        RoomShown {
            held_for_others: room.held_for_others(),
            margin: room.margin(),
            margin_asked_by: room.margin_asked_by().map(|promise| promise.name.clone()),
            margin_line: margin_in_words(&room),
            left: room.left(),
            available: room.available,
            reserve: room.reserve,
            promised: room.promised,
            cores,
            slots: room.slots,
            unseen: room.unseen,
            waiting,
            waiting_unread,
            now,
        }
    }
}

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

fn memory_in_words(memory: &Memory) -> String {
    match memory {
        Memory::Known { bytes } => bytes_in_words(*bytes),
        Memory::Unknown { why } => format!("unknown ({why})"),
    }
}

fn cores_in_words(cores: &Cores) -> String {
    const PROMISES_NOTHING: &str = "wf admits by memory alone and promises nothing about cores, so no memory left to admit into does not mean the machine is in use";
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

fn since_in_words(since: SignedDuration) -> String {
    let seconds = SignedDuration::from_secs(since.as_secs().max(0));
    format!("{seconds:#}")
}

impl Render for RoomShown {
    fn human(&self) -> String {
        let mut lines = vec![
            format!("available: {}", memory_in_words(&self.available)),
            format!(
                "kept back for the rest of the machine: {}",
                bytes_in_words(self.reserve)
            ),
        ];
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
                String::from("IN USE"),
                String::from("PEAK"),
                String::from("COUNTED ON"),
                String::from("HELD BACK"),
                String::from("WHY"),
            ]];
            for promise in &self.promised {
                rows.push([
                    promise.name.to_string(),
                    promise
                        .ours
                        .map_or_else(|| String::from("another factory's"), |id| id.to_string()),
                    promise.tag.clone().unwrap_or_else(|| String::from("-")),
                    bytes_in_words(promise.needed),
                    memory_in_words(&promise.held),
                    promise
                        .peak
                        .map_or_else(|| String::from("-"), bytes_in_words),
                    bytes_in_words(promise.expected.size),
                    bytes_in_words(promise.held_back),
                    promise.expected.basis.to_string(),
                ]);
            }
            lines.push(table(&rows));
        }
        lines.push(self.margin_line.clone());
        lines.push(format!(
            "left to admit into: {}",
            self.left.map_or_else(
                || String::from("nothing, while the available memory is unknown"),
                bytes_in_words
            )
        ));
        lines.push(cores_in_words(&self.cores));
        if let Some(why) = &self.waiting_unread {
            lines.push(format!("which commands wait for room is unknown: {why}"));
        }
        if !self.waiting.is_empty() {
            lines.push(String::from(
                "waiting: this store's commands refused in the last five minutes and not started since",
            ));
            let mut rows = vec![[
                String::from("COMMAND"),
                String::from("REFUSED SINCE"),
                String::from("FOR"),
                String::from("REFUSALS"),
                String::from("WAITS FOR"),
            ]];
            for waiting in &self.waiting {
                rows.push([
                    waiting.argv.clone(),
                    waiting
                        .first_refused
                        .strftime("%Y-%m-%d %H:%M:%S UTC")
                        .to_string(),
                    since_in_words(self.now.duration_since(waiting.first_refused)),
                    waiting.refusals.to_string(),
                    waiting.why.clone(),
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
            ]];
            for slot in &self.slots {
                let holders: Vec<&str> = slot.held_by.iter().map(JobName::as_str).collect();
                rows.push([
                    slot.name.clone(),
                    slot.capacity
                        .map_or_else(|| String::from("unset, admits all"), |c| c.to_string()),
                    if holders.is_empty() {
                        String::from("-")
                    } else {
                        holders.join(", ")
                    },
                ]);
            }
            lines.push(table(&rows));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};
    use jobs::{DEFAULT_MEMORY_SETTLE, JobId, Promise, Room, Slot};
    use os::{Cores, JobName, Memory, Promised};

    use super::{RoomShown, STILL_WAITING, Waiting, still_waiting};
    use crate::output::Render;

    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;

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
                name: JobName::new(format!("wf-1-{id}")).unwrap(),
                memory_needed: Some(needed),
                slots: Vec::new(),
                held,
                peak,
                earlier_peak,
                launched_at,
            };
            Promise {
                ours: (id != 9).then_some(JobId(id)),
                tag: Some(tag.to_owned()),
                ..Promise::of(&service, needed, now, DEFAULT_MEMORY_SETTLE)
            }
        };
        let room = Room {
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
            slots: vec![
                Slot {
                    name: String::from("heavy"),
                    capacity: Some(2),
                    held_by: vec![JobName::new("wf-1-4").unwrap()],
                },
                Slot {
                    name: String::from("gpu"),
                    capacity: None,
                    held_by: Vec::new(),
                },
            ],
            unseen: None,
        };
        let cores = Cores::Known {
            count: 24,
            load_one_minute: 10.5,
        };
        let waiting = vec![Waiting {
            argv: String::from(r#"["fan", "part-7"]"#),
            first_refused: now - SignedDuration::from_mins(12),
            last_refused: now - SignedDuration::from_secs(20),
            refusals: 25,
            why: String::from("it needs 4.0 GiB free, and 2.5 GiB is left to admit into"),
        }];
        assert_eq!(
            RoomShown::new(room, cores, Ok(waiting), now).human(),
            r#"available: 16.0 GiB
kept back for the rest of the machine: 3.0 GiB
held back for running jobs that named a need: 5.5 GiB
JOB      ID                 TAG       DECLARED  IN USE                 PEAK     COUNTED ON  HELD BACK  WHY
wf-1-4   4                  t1.a1.s3  10.0 GiB  1.0 GiB                2.0 GiB  2.0 GiB     1.0 GiB    it has peaked at 2.0 GiB
wf-1-7   7                  t2.a1.s5  2.0 GiB   unknown (not started)  -        2.0 GiB     2.0 GiB    its memory cannot be read, so its declared need: not started
wf-1-8   8                  t3.a1.s1  4.0 GiB   100 MiB                100 MiB  1.0 GiB     924 MiB    earlier runs of its command peaked at 1.0 GiB
wf-1-9   another factory's  t5.a2.s1  1.0 GiB   200 MiB                200 MiB  1.0 GiB     824 MiB    settling until 2027-01-15 08:06:30 UTC, so its declared need
wf-1-11  11                 t6.a1.s1  1.0 GiB   200 MiB                200 MiB  1.0 GiB     824 MiB    started by a wf that records no launch time, so its declared need
one margin for any running job outgrowing what it has shown: 1.0 GiB, half the 2.0 GiB that wf-1-4 has shown, the most any running job has shown
left to admit into: 6.4 GiB
cores: 24, one-minute load 10.5, about 13 idle; wf admits by memory alone and promises nothing about cores, so no memory left to admit into does not mean the machine is in use
waiting: this store's commands refused in the last five minutes and not started since
COMMAND            REFUSED SINCE            FOR  REFUSALS  WAITS FOR
["fan", "part-7"]  2027-01-15 07:53:00 UTC  12m  25        it needs 4.0 GiB free, and 2.5 GiB is left to admit into
SLOT   CAPACITY           TAKEN BY
heavy  2                  wf-1-4
gpu    unset, admits all  -"#
        );
    }

    #[test]
    fn a_command_refused_once_and_never_asked_for_again_stops_showing_as_waiting() {
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        let refused = |argv: &str, last: SignedDuration| Waiting {
            argv: argv.to_owned(),
            first_refused: now - SignedDuration::from_hours(3),
            last_refused: now - last,
            refusals: 2,
            why: String::from("it needs 4.0 GiB free"),
        };
        let kept = still_waiting(
            vec![
                refused("asked again a moment ago", SignedDuration::from_secs(15)),
                refused("asked at the edge", STILL_WAITING),
                refused("given up on", STILL_WAITING + SignedDuration::from_secs(1)),
            ],
            now,
        );
        let argvs: Vec<&str> = kept.iter().map(|seen| seen.argv.as_str()).collect();
        assert_eq!(argvs, ["asked again a moment ago", "asked at the edge"]);
    }
}
