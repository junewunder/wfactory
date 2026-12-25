use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context;
use jobs::bytes_in_words;
use lane::covers;
use os::Memory;
use rusqlite::{Connection, params};
use serde::Serialize;
use tracker::{LaneWait, RunId, WaitsOn, lane_of_holder};
use wf::Timestamp;

use crate::calls::StateLog;
use crate::lanes_spent::Life;
use crate::spent::in_words;
use crate::spent_trend::median;

const MINUTE_SECONDS: i64 = 60;

const MEMORY_OF_EACH_MINUTE: &str = "
SELECT minute, sum(coalesce(held, most)), max(held IS NULL)
FROM job_memory WHERE minute BETWEEN ?1 AND ?2 GROUP BY minute ORDER BY minute";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LanesRan {
    pub ran: usize,
    pub most_at_once: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct JobMemory {
    pub median_bytes: Option<u64>,
    pub highest_bytes: Option<u64>,
    pub highest_at: Option<Timestamp>,
    pub minutes: i64,
    pub minutes_read: usize,
    pub minutes_counting_files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MachineMemory {
    pub total: Memory,
    pub reserve_bytes: u64,
    pub for_jobs_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Waits {
    pub waits: usize,
    pub waited_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SlotWaits {
    pub slot: String,
    #[serde(flatten)]
    pub waits: Waits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitsForRoom {
    pub memory: Waits,
    pub slots: Vec<SlotWaits>,
    pub something_else: Waits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MachineSpent {
    pub from: Timestamp,
    pub until: Timestamp,
    pub run: Option<RunId>,
    pub log_begins: Option<Timestamp>,
    pub lanes: LanesRan,
    pub memory: JobMemory,
    pub machine: MachineMemory,
    pub waits: WaitsForRoom,
}

impl MachineMemory {
    pub fn of(total: Memory, reserve_bytes: u64) -> MachineMemory {
        MachineMemory {
            for_jobs_bytes: total
                .known()
                .map(|total| total.saturating_sub(reserve_bytes)),
            total,
            reserve_bytes,
        }
    }

    fn in_words(&self) -> String {
        match (&self.total, self.for_jobs_bytes) {
            (Memory::Known { bytes }, Some(for_jobs)) => format!(
                "{}: {} less the {} kept back",
                bytes_in_words(for_jobs),
                bytes_in_words(*bytes),
                bytes_in_words(self.reserve_bytes)
            ),
            (Memory::Unknown { why }, _) => format!("not known: {why}"),
            (Memory::Known { .. }, None) => String::from("not known"),
        }
    }
}

impl LanesRan {
    fn of(lives: &[Life], from: i64) -> LanesRan {
        let holders = |lives: &mut dyn Iterator<Item = &Life>| {
            lives
                .map(|life| life.holder.as_str())
                .collect::<BTreeSet<_>>()
                .len()
        };
        LanesRan {
            ran: holders(&mut lives.iter()),
            most_at_once: lives
                .iter()
                .map(|life| life.from.max(from))
                .map(|at| {
                    holders(
                        &mut lives
                            .iter()
                            .filter(|life| covers(life.from, life.until, at)),
                    )
                })
                .max()
                .unwrap_or(0),
        }
    }
}

impl JobMemory {
    fn during(conn: &Connection, from: Timestamp, until: Timestamp) -> anyhow::Result<JobMemory> {
        let (first, last) = (jobs::memory_minute(from), jobs::memory_minute(until));
        let sums: Vec<(i64, i64, bool)> = conn
            .prepare(MEMORY_OF_EACH_MINUTE)?
            .query_map(params![first, last], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        let highest = sums
            .iter()
            .rev()
            .max_by_key(|(_, bytes, _)| *bytes)
            .copied();
        Ok(JobMemory {
            median_bytes: median(sums.iter().map(|(_, bytes, _)| *bytes).collect())
                .map(u64::try_from)
                .transpose()?,
            highest_bytes: highest
                .map(|(_, bytes, _)| u64::try_from(bytes))
                .transpose()?,
            highest_at: highest
                .map(|(minute, _, _)| Timestamp::from_second(minute.saturating_mul(MINUTE_SECONDS)))
                .transpose()?,
            minutes: last - first + 1,
            minutes_read: sums.len(),
            minutes_counting_files: sums.iter().filter(|(_, _, files)| *files).count(),
        })
    }

    fn rows(&self) -> [[String; 2]; 2] {
        let words = |bytes: Option<u64>| {
            bytes.map_or_else(|| String::from("no job was read"), bytes_in_words)
        };
        let highest = words(self.highest_bytes);
        [
            [
                String::from("memory of this factory's jobs, median minute"),
                words(self.median_bytes),
            ],
            [
                String::from("memory of this factory's jobs, highest minute"),
                match self.highest_at {
                    Some(at) => format!("{highest}, at {at:.0}"),
                    None => highest,
                },
            ],
        ]
    }

    fn read_in_words(&self) -> String {
        let read = format!(
            "Some job was read in {} of the period's {} minutes; the median leaves the others out.",
            self.minutes_read, self.minutes
        );
        match self.minutes_counting_files {
            0 => read,
            counting => format!(
                "{read} In {counting} of them, files the system kept in memory for a job are counted too."
            ),
        }
    }
}

impl Waits {
    fn add(&mut self, waited_ms: i64) {
        self.waits += 1;
        self.waited_ms += waited_ms;
    }

    fn row(self, on: String) -> [String; 3] {
        [on, self.waits.to_string(), in_words(self.waited_ms)]
    }
}

fn end_of(wait: &LaneWait, lives: &[Life], now: i64) -> i64 {
    let began = wait.started_at.as_millisecond();
    wait.ended_at
        .map_or_else(
            || {
                lives
                    .iter()
                    .filter(|life| life.holder == wait.holder && life.from <= began)
                    .map(|life| life.until)
                    .max()
                    .unwrap_or(began)
            },
            Timestamp::as_millisecond,
        )
        .min(now)
}

impl WaitsForRoom {
    fn of<'s>(
        waits: &[LaneWait],
        lives: &[Life],
        slots_of_the_machine: impl IntoIterator<Item = &'s str>,
        from: i64,
        now: i64,
    ) -> WaitsForRoom {
        let mut memory = Waits::default();
        let mut something_else = Waits::default();
        let mut slots: BTreeMap<&str, Waits> = slots_of_the_machine
            .into_iter()
            .map(|slot| (slot, Waits::default()))
            .collect();
        let of_a_lane = |holder: &str| {
            lane_of_holder(holder).is_some() || lives.iter().any(|life| life.holder == holder)
        };
        for wait in waits
            .iter()
            .filter(|wait| wait.waits_on == WaitsOn::Room && of_a_lane(&wait.holder))
        {
            let waited_ms = end_of(wait, lives, now) - wait.started_at.as_millisecond().max(from);
            if waited_ms <= 0 {
                continue;
            }
            if wait.memory.is_some() {
                memory.add(waited_ms);
            }
            for slot in wait.slots.iter().collect::<BTreeSet<_>>() {
                slots.entry(slot).or_default().add(waited_ms);
            }
            if wait.memory.is_none() && wait.slots.is_empty() {
                something_else.add(waited_ms);
            }
        }
        WaitsForRoom {
            memory,
            slots: slots
                .into_iter()
                .map(|(slot, waits)| SlotWaits {
                    slot: slot.to_owned(),
                    waits,
                })
                .collect(),
            something_else,
        }
    }

    fn table(&self) -> String {
        let mut rows = vec![["LANES WAITED FOR", "WAITS", "TIME"].map(String::from)];
        rows.push(self.memory.row(String::from("memory")));
        rows.extend(
            self.slots
                .iter()
                .map(|slot| slot.waits.row(format!("the slot {}", slot.slot))),
        );
        if self.something_else.waits > 0 {
            rows.push(
                self.something_else
                    .row(String::from("something else, such as disk space")),
            );
        }
        wf::table(&rows)
    }
}

pub fn machine_spent<'s>(
    log: &StateLog,
    conn: &Connection,
    since: Option<Timestamp>,
    now: Timestamp,
    machine: MachineMemory,
    slots_of_the_machine: impl IntoIterator<Item = &'s str>,
    is_alive: &dyn Fn(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<MachineSpent> {
    let (run, since) = match since {
        Some(since) => (None, since),
        None => {
            let open = tracker::open_run_in(conn)?.context(
                "no run is open, so there is no period to show: name one with --since, such as --since 14d",
            )?;
            (Some(open.id), open.started_at)
        }
    };
    let (from, until) = (since.as_millisecond(), now.as_millisecond());
    let lives = log.lives(from, until, is_alive)?;
    let waits = tracker::waits_of_every_lane_during(conn, since, now)?;
    Ok(MachineSpent {
        from: since,
        until: now,
        run,
        log_begins: log
            .begins()?
            .filter(|begins| *begins > from)
            .map(Timestamp::from_millisecond)
            .transpose()?,
        lanes: LanesRan::of(&lives, from),
        memory: JobMemory::during(conn, since, now)?,
        machine,
        waits: WaitsForRoom::of(&waits, &lives, slots_of_the_machine, from, until),
    })
}

impl MachineSpent {
    pub fn human(&self) -> String {
        let period = format!("{:.0} to {:.0}", self.from, self.until);
        let of = match self.run {
            Some(_) => format!("The open run, {period}"),
            None => format!("From {period}"),
        };
        let mut figures = vec![[
            String::from("lanes that ran"),
            format!(
                "{}, at most {} at once",
                self.lanes.ran, self.lanes.most_at_once
            ),
        ]];
        figures.extend(self.memory.rows());
        figures.push([
            String::from("memory jobs may use on this machine"),
            self.machine.in_words(),
        ]);
        let begins = self.log_begins.map(|begins| {
            format!("The log begins at {begins:.0}, so lanes that ran only before it are missing.")
        });
        [
            Some(of),
            Some(String::from(
                "Only this factory's jobs are counted, not those of other factories or other programs on the machine.",
            )),
            begins,
            Some(wf::table(&figures)),
            Some(self.memory.read_in_words()),
            Some(self.waits.table()),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n\n")
    }
}
