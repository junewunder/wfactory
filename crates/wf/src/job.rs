use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, Jobs, Policy, Promise, Request, Room, Slot, bytes_in_words};
use machines::Machine;
use os::{JobName, Memory, Systemd};
use serde::Serialize;
use store::Transition;

use crate::cli::JobCommand;
use crate::commands::{open_store, table};
use crate::output::{Output, Render};

pub const JOBS_DIR: &str = "jobs";
pub const OWNER_ACTOR: &str = "owner";
pub const PASSED_THROUGH: [&str; 3] = ["PATH", "HOME", lane::USAGE_FILE_ENV];

const WAIT_SUCCEEDED: u8 = 0;
const WAIT_ENDED_OTHERWISE: u8 = 1;
const WAIT_TIMED_OUT: u8 = 2;

pub fn execute(
    command: &JobCommand,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    memory_reserve: u64,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let os = Systemd::new();
    let mut store = open_store(state_dir, now)?;
    let policy = Policy {
        memory_reserve,
        machine_file: Some(jobs::machine_file()),
        ..Policy::default()
    };
    let mut jobs = Jobs::new(&mut store, &os).with_policy(policy);
    match command {
        JobCommand::Start {
            dir,
            env,
            memory_max,
            memory_needed,
            slots,
            stop_timeout,
            command,
        } => {
            let output_dir = state_dir.join(JOBS_DIR);
            std::fs::create_dir_all(&output_dir)
                .with_context(|| format!("cannot create {}", output_dir.display()))?;
            let dir = match dir {
                Some(dir) => std::path::absolute(dir)
                    .with_context(|| format!("cannot resolve {}", dir.display()))?,
                None => std::env::current_dir().context("cannot read the current directory")?,
            };
            let request = Request {
                sandbox: None,
                command: command.clone(),
                dir,
                env: job_env(env),
                output_dir,
                memory_max: *memory_max,
                memory_needed: *memory_needed,
                slots: slots.clone(),
                stop_timeout: stop_timeout.unsigned_abs(),
                time_limit: None,
                tag: None,
            };
            let job = jobs.launch(&request, OWNER_ACTOR, now)?;
            out.show(&Launched {
                id: job.id,
                name: job.name.clone(),
                state: job.state.to_string(),
                output: job.spec.output.clone(),
            })?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::List { state } => {
            out.show(&JobTable(jobs.list(*state)?))?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Show { id } => {
            let (job, transitions) = jobs.show(JobId(*id))?;
            out.show(&Shown { job, transitions })?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Stop { id, note } => {
            out.show(&Moved(jobs.stop(JobId(*id), OWNER_ACTOR, note, now)?))?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Observe { id: Some(id) } => {
            out.show(&Moved(jobs.observe(JobId(*id), now)?))?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Observe { id: None } => {
            out.show(&JobTable(jobs.observe_all(now)?))?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Wait { id, timeout, poll } => {
            wait(&mut jobs, JobId(*id), *timeout, *poll, clock, out)
        }
        JobCommand::Sweep => {
            out.show(&Swept(jobs.sweep()?))?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Room => {
            out.show(&RoomShown::from(jobs.room(now)?))?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

pub fn job_env(given: &[(String, String)]) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = PASSED_THROUGH
        .iter()
        .filter_map(|key| {
            std::env::var(key)
                .ok()
                .map(|value| ((*key).to_owned(), value))
        })
        .collect();
    env.extend(given.iter().cloned());
    env
}

fn wait(
    jobs: &mut Jobs<'_>,
    id: JobId,
    timeout: Option<SignedDuration>,
    poll: SignedDuration,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let started = clock();
    loop {
        let job = jobs.observe(id, clock())?;
        if job.state.is_final() {
            let code = match &job.ending {
                Some(ending) if ending.succeeded() => WAIT_SUCCEEDED,
                _ => WAIT_ENDED_OTHERWISE,
            };
            out.show(&Waited {
                job,
                still_running_after: None,
            })?;
            return Ok(ExitCode::from(code));
        }
        if let Some(timeout) = timeout
            && clock().duration_since(started) >= timeout
        {
            out.show(&Waited {
                job,
                still_running_after: Some(timeout),
            })?;
            return Ok(ExitCode::from(WAIT_TIMED_OUT));
        }
        std::thread::sleep(poll.unsigned_abs());
    }
}

#[derive(Debug, Serialize)]
struct Launched {
    id: JobId,
    name: JobName,
    state: String,
    output: PathBuf,
}

impl Render for Launched {
    fn human(&self) -> String {
        format!(
            "started job {} as {}\noutput: {}",
            self.id,
            self.name,
            self.output.display()
        )
    }
}

fn describe(job: &Job) -> String {
    let mut line = format!("job {} ({}): {}", job.id, job.name, job.state);
    if let Some(ending) = &job.ending {
        line.push_str(&format!(", {}", ending.ended));
    }
    line
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Moved(Job);

impl Render for Moved {
    fn human(&self) -> String {
        describe(&self.0)
    }
}

#[derive(Debug, Serialize)]
struct Waited {
    job: Job,
    #[serde(skip_serializing_if = "Option::is_none")]
    still_running_after: Option<SignedDuration>,
}

impl Render for Waited {
    fn human(&self) -> String {
        match self.still_running_after {
            None => describe(&self.job),
            Some(after) => format!(
                "job {} ({}) is still {} after {after:#}",
                self.job.id, self.job.name, self.job.state
            ),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct JobTable(Vec<Job>);

impl Render for JobTable {
    fn human(&self) -> String {
        let mut rows = vec![[
            String::from("ID"),
            String::from("STATE"),
            String::from("NAME"),
            String::from("ENDING"),
            String::from("COMMAND"),
        ]];
        for job in &self.0 {
            rows.push([
                job.id.to_string(),
                job.state.to_string(),
                job.name.to_string(),
                job.ending
                    .as_ref()
                    .map_or_else(|| String::from("-"), |ending| ending.ended.to_string()),
                job.spec.command.join(" "),
            ]);
        }
        table(&rows)
    }
}

#[derive(Debug, Serialize)]
struct Shown {
    job: Job,
    transitions: Vec<Transition>,
}

impl Render for Shown {
    fn human(&self) -> String {
        let job = &self.job;
        let mut lines = vec![
            describe(job),
            format!("command: {}", job.spec.command.join(" ")),
            format!("dir: {}", job.spec.dir.display()),
            format!("output: {}", job.spec.output.display()),
            format!("launched: {}", job.launched_at),
        ];
        if let Some(ended_at) = job.ended_at {
            lines.push(format!("ended: {ended_at}"));
        }
        if let Some(ending) = &job.ending {
            let mut usage = Vec::new();
            if let Some(peak) = ending.memory_peak {
                usage.push(format!("memory peak {peak} bytes"));
            }
            if let Some(cpu) = ending.cpu_ns {
                usage.push(format!(
                    "cpu {:#}",
                    SignedDuration::from_nanos(cpu_nanos(cpu))
                ));
            }
            if !usage.is_empty() {
                lines.push(format!("used: {}", usage.join(", ")));
            }
        }
        lines.push(String::new());
        let mut rows = vec![[
            String::from("AT"),
            String::from("ACTOR"),
            String::from("TRANSITION"),
            String::from("NOTE"),
        ]];
        for transition in &self.transitions {
            rows.push([
                transition.at.to_string(),
                transition.actor.clone(),
                format!(
                    "{} --{}--> {}",
                    transition.from, transition.event, transition.to
                ),
                transition.note.clone(),
            ]);
        }
        lines.push(table(&rows));
        lines.join("\n")
    }
}

fn cpu_nanos(cpu: u64) -> i64 {
    i64::try_from(cpu).unwrap_or(i64::MAX)
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Swept(Vec<JobName>);

impl Render for Swept {
    fn human(&self) -> String {
        if self.0.is_empty() {
            String::from("nothing to sweep")
        } else {
            self.0
                .iter()
                .map(|name| format!("swept {name}"))
                .collect::<Vec<_>>()
                .join("\n")
        }
    }
}

#[derive(Debug, Serialize)]
struct RoomShown {
    available: Memory,
    reserve: u64,
    promised: Vec<Promise>,
    held_for_others: u64,
    left: Option<u64>,
    slots: Vec<Slot>,
    unseen: Option<String>,
}

impl From<Room> for RoomShown {
    fn from(room: Room) -> RoomShown {
        RoomShown {
            held_for_others: room.held_for_others(),
            left: room.left(),
            available: room.available,
            reserve: room.reserve,
            promised: room.promised,
            slots: room.slots,
            unseen: room.unseen,
        }
    }
}

fn memory_in_words(memory: &Memory) -> String {
    match memory {
        Memory::Known { bytes } => bytes_in_words(*bytes),
        Memory::Unknown { why } => format!("unknown ({why})"),
    }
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
                "held for running jobs that named a need: {}",
                bytes_in_words(self.held_for_others)
            ));
            let mut rows = vec![[
                String::from("JOB"),
                String::from("ID"),
                String::from("TAG"),
                String::from("DECLARED"),
                String::from("IN USE"),
                String::from("PEAK"),
                String::from("EXPECTED"),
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
                    bytes_in_words(promise.expected.bytes),
                    bytes_in_words(promise.yet_to_grow),
                    promise.expected.basis.to_string(),
                ]);
            }
            lines.push(table(&rows));
        }
        lines.push(format!(
            "left to admit into: {}",
            self.left.map_or_else(
                || String::from("nothing, while the available memory is unknown"),
                bytes_in_words
            )
        ));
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
    use os::{JobName, Memory, Promised};

    use super::RoomShown;
    use crate::output::Render;

    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;

    #[test]
    fn room_shows_each_running_need_with_what_it_holds_back_and_why_and_who_holds_each_slot() {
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
        assert_eq!(
            RoomShown::from(room).human(),
            "available: 16.0 GiB
kept back for the rest of the machine: 3.0 GiB
held for running jobs that named a need: 7.0 GiB
JOB      ID                 TAG       DECLARED  IN USE                 PEAK     EXPECTED  HELD BACK  WHY
wf-1-4   4                  t1.a1.s3  10.0 GiB  1.0 GiB                2.0 GiB  3.0 GiB   2.0 GiB    it has peaked at 2.0 GiB
wf-1-7   7                  t2.a1.s5  2.0 GiB   unknown (not started)  -        2.0 GiB   2.0 GiB    its memory cannot be read, so its declared need: not started
wf-1-8   8                  t3.a1.s1  4.0 GiB   100 MiB                100 MiB  1.5 GiB   1.4 GiB    earlier runs of its command peaked at 1.0 GiB
wf-1-9   another factory's  t5.a2.s1  1.0 GiB   200 MiB                200 MiB  1.0 GiB   824 MiB    settling until 2027-01-15 08:06:30 UTC, so its declared need
wf-1-11  11                 t6.a1.s1  1.0 GiB   200 MiB                200 MiB  1.0 GiB   824 MiB    started by a wf that records no launch time, so its declared need
left to admit into: 5.9 GiB
SLOT   CAPACITY           TAKEN BY
heavy  2                  wf-1-4
gpu    unset, admits all  -"
        );
    }
}
