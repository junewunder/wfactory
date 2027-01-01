#![deny(clippy::print_stdout, clippy::print_stderr)]

mod decide;
mod disk;
mod earlier;
mod error;
mod folder_wait;
mod follow;
mod hold;
mod limit_for_a_while;
mod line;
mod machine;
mod machine_change;
mod memory_hold;
mod old_outputs;
mod reservation;
mod runner;
mod types;
mod wait;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use machines::job::{Event, State};
use machines::{Machine, step};
use os::{
    Admission, Curve, EarlierPeak, End, ForgetError, InLine, JobName, JobSpec, Memory, NotAdmitted,
    Observed, Os, SlotUse, StartError, Unreachable,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};
use store::{Store, Transition};

pub use crate::decide::next_event;
pub use crate::disk::DiskSpace;
pub use crate::earlier::{CountedAt, EarlierGoodRuns, RunBefore, latest_runs_naming};
pub use crate::error::Error;
pub use crate::folder_wait::{FolderWait, command_in_brief};
pub use crate::follow::{FOLLOWED_EVENT, FOLLOWING_LAPSES, Reads, SEEN_EVENT, memory_minute};
use crate::hold::Takers;
pub use crate::hold::{SlotHold, TakesSlots};
pub use crate::limit_for_a_while::{
    EndsByItself, ForAWhile, LIMIT_FOR_A_WHILE_EVENT, LimitStands, LimitsNow, until_then_in_words,
};
use crate::line::{Asking, Size, still_in_line, took_up_its_rested_place};
pub use crate::line::{
    FIRST_IN_LINE_POLL, PLACE_IN_LINE_EVENT, PLACE_LASTS_UNHEARD, PlaceFor, Standing,
};
pub use crate::machine::{
    BadMachineFile, CPU_WEIGHT_THAT_GIVES_WAY, MACHINE_FILE, MachineLimits, RunnerPicked,
    SLOT_NAME_RULE, USUAL_CPU_WEIGHT, WhyThisRunner, config_dir, is_slot_name, machine_file,
    parse_size,
};
pub use crate::machine_change::{
    Change, LastChange, Limit, NewLimit, NotChanged, change_limit, last_changes,
};
use crate::memory_hold::any_memory_is_held;
pub use crate::memory_hold::{HeldForACheck, MEMORY_HOLD_EVENT};
pub use crate::old_outputs::{
    CUT_KEEPS_BYTES, DEFAULT_OUTPUTS_KEPT, OUTPUTS_CUT_EVENT, OutputsCut, OutputsKept,
    cut_old_outputs, is_cut_note,
};
pub use crate::reservation::RESERVATION_ENDED_EVENT;
use crate::reservation::{Counted, Reservation};
pub use crate::runner::{
    UnderAnotherRunner, job_of_process_under_any_runner, job_runner, job_runner_and_why,
    job_runner_picked_at_each_use, job_runner_read_within, service_of_process_under_any_runner,
};
pub use crate::types::{
    Basis, CountsFiles, DEFAULT_LAUNCH_TIMEOUT, DEFAULT_MEMORY_RESERVE, DEFAULT_MEMORY_SETTLE,
    EARLIER_RUNS, Ended, Ending, Expected, Job, JobId, MARGIN_FLOOR, NoRoom, Policy, Promise,
    READINGS_APART, RETURNS_HELD, Request, Room, Slot, StoredSpec, bytes_in_words, env_sha256,
    margin_for,
};
pub use crate::wait::{
    CALLER_STOPPED_ASKING, DEFAULT_ROOM_POLL, ENDED_EVENT, FOUND_ROOM_EVENT, LAUNCHED_EVENT,
    LEFT_WITHOUT_ROOM_EVENT, Lacks, MAX_ROOM_POLL, REFUSED_EVENT, ROOM_LOG_EVERY,
    WAIT_HEARD_WITHIN, WAITS_FOR_ROOM_EVENT, WaitForRoom,
};

pub const JOBS_ACTOR: &str = "jobs";

pub fn output_in(folder: &Path, job: JobId) -> PathBuf {
    folder.join(format!("{}.out", job.0))
}

fn remove_tmpdir(job: &Job) {
    let Some(name) = &job.spec.own_tmpdir else {
        return;
    };
    let Some(path) = os::job_tmpdir_path(name) else {
        return;
    };
    if let Err(error) = std::fs::remove_dir_all(&path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(name: "job.tmpdir_left", id = job.id.0, path = %path.display(), why = %error, "job.tmpdir_left");
    }
}

pub struct Jobs<'a> {
    store: &'a mut Store,
    os: &'a dyn Os,
    policy: Policy,
    prefix: String,
    takes_slots: TakesSlots,
    keeps_awake: bool,
    own_tmpdir: bool,
    room_read: Cell<Option<Duration>>,
}

pub fn name_prefix(store_id: &str) -> String {
    let hex: String = store_id.chars().filter(char::is_ascii_hexdigit).collect();
    let tail = hex.get(hex.len().saturating_sub(8)..).unwrap_or(&hex);
    format!("wf-{tail}-")
}

#[derive(Debug, Clone)]
pub struct AfterStop {
    pub job: Job,
    pub asked: bool,
}

struct Admitted {
    admission: Option<Admission>,
    earlier: EarlierRuns,
    size: Size,
    cpu_weight: Option<u32>,
    launched_by: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Runs {
    ToItsEnd,
    UntilStopped,
}

struct Recorded {
    job: Job,
    spec: JobSpec,
    reservation: Option<Reservation>,
    admission: Option<Admission>,
}

struct Followed {
    job: Job,
    is_recorded: bool,
}

impl Followed {
    fn recorded(job: Job) -> Followed {
        Followed {
            job,
            is_recorded: true,
        }
    }
}

struct Outcome {
    ending: Ending,
    ended_at: Timestamp,
    launch_failed_on: Option<LaunchFailedOn>,
}

enum LaunchFailedOn {
    ProgramMissing(String),
    ManagerUnreachable(String),
}

impl LaunchFailedOn {
    fn of(os: &dyn Os, spec: &JobSpec, error: &StartError) -> Option<LaunchFailedOn> {
        match error {
            StartError::Unreachable(unreachable) => {
                Some(LaunchFailedOn::ManagerUnreachable(unreachable.why.clone()))
            }
            StartError::EmptyCommand(_)
            | StartError::Refused { .. }
            | StartError::SandboxRefused { .. }
            | StartError::NotAsked { .. } => {
                os::missing_program(os, spec, error).map(LaunchFailedOn::ProgramMissing)
            }
        }
    }

    fn detail(&self) -> (&'static str, &str) {
        match self {
            LaunchFailedOn::ProgramMissing(program) => (PROGRAM_MISSING, program),
            LaunchFailedOn::ManagerUnreachable(why) => (MANAGER_UNREACHABLE, why),
        }
    }
}

impl<'a> Jobs<'a> {
    pub fn new(store: &'a mut Store, os: &'a dyn Os) -> Jobs<'a> {
        let prefix = name_prefix(&store.id().to_string());
        Jobs {
            store,
            os: os.picked_now().unwrap_or(os),
            policy: Policy::default(),
            prefix,
            takes_slots: TakesSlots::default(),
            keeps_awake: false,
            own_tmpdir: false,
            room_read: Cell::new(None),
        }
    }

    pub fn with_policy(mut self, policy: Policy) -> Jobs<'a> {
        self.policy = policy;
        self
    }

    pub fn keeping_the_machine_awake(mut self, keeps_awake: bool) -> Jobs<'a> {
        self.keeps_awake = keeps_awake;
        self
    }

    pub fn with_own_tmpdir(mut self, own_tmpdir: bool) -> Jobs<'a> {
        self.own_tmpdir = own_tmpdir;
        self
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    pub fn store(&self) -> &Store {
        self.store
    }

    pub fn disk(&self) -> DiskSpace {
        DiskSpace::read(self.store, self.os)
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn room(&self, now: Timestamp) -> Result<Room, Error> {
        self.room_under(None, now)
    }

    fn room_under(&self, admission: Option<&Admission>, now: Timestamp) -> Result<Room, Error> {
        let reserved_before_running_is_read = self.os.reserved();
        let began = os::call_began();
        let running = self.os.promised();
        self.room_read.set(Some(began.elapsed()));
        let running = running.map_err(|unreachable| {
            format!("{} did not answer: {}", unreachable.runner, unreachable.why)
        });
        let read = reserved_before_running_is_read
            .map_err(|unreachable| unreachable.why)
            .and_then(|reserved| running.map(|running| (running, reserved)));
        let ((running, reserved), unseen) = match read {
            Ok(read) => (read, None),
            Err(why) => (<(Vec<_>, Vec<_>)>::default(), Some(why)),
        };
        let (line, unseen) = match self.line() {
            Ok(line) => (still_in_line(line, admission, now), unseen),
            Err(unreachable) => (Vec::new(), unseen.or(Some(unreachable.why))),
        };
        let counted = Counted::of(
            running,
            reserved,
            admission,
            self.policy.launch_timeout,
            now,
        );
        let settle = self.policy.memory_settle;
        let in_use_by_jobs = counted
            .running
            .iter()
            .filter_map(|service| service.held.known().or(service.memory_needed))
            .fold(0, u64::saturating_add);
        let running = counted.running.iter().filter_map(|service| {
            let needed = service.memory_needed?;
            Some(Promise::of(service, needed, now, settle))
        });
        let not_started = counted.not_started.iter().filter_map(Promise::not_started);
        let mut promised: Vec<Promise> = running.chain(not_started).collect();
        for promise in &mut promised {
            if let Some(job) = by_name(self.store.sql()?, &promise.name)? {
                promise.ours = Some(job.id);
                promise.tag = job.tag;
            }
        }
        let limits = self.machine_limits(now)?;
        let end_by_themselves = self.end_by_themselves(&limits);
        let machine = limits.in_effect;
        let mut capacities = self.policy.slots.clone();
        capacities.extend(machine.slots);
        let mut names: Vec<String> = capacities.keys().cloned().collect();
        names.extend(
            counted
                .all()
                .flat_map(|service| service.slots.iter().cloned()),
        );
        names.sort();
        names.dedup();
        let slots = names
            .into_iter()
            .map(|name| {
                let Takers { held_by, holds } = Takers::of(&counted, &name);
                Slot {
                    capacity: capacities.get(&name).copied(),
                    held_by,
                    holds,
                    name,
                }
            })
            .collect();
        let mut room = Room {
            disk: DiskSpace::read(self.store, self.os),
            available: self.os.memory_available(),
            memory_pressure: self.os.memory_pressure(),
            memory_limit: self.os.memory_limit(),
            reserve: machine.memory_reserve.unwrap_or(self.policy.memory_reserve),
            promised,
            in_use_by_jobs,
            slots,
            line,
            unseen,
            end_by_themselves,
        }
        .holding_only_the_largest_returns();
        if !self.os.names_other_factories() {
            room.unname_all_but(&self.prefix);
        }
        Ok(room)
    }

    fn line(&self) -> Result<Vec<InLine>, Unreachable> {
        let line = self.os.line()?;
        if self.os.names_other_factories() {
            return Ok(line);
        }
        Ok(line
            .into_iter()
            .map(|seen| InLine {
                ticket: seen.ticket.unnamed_unless_of(&self.prefix),
                ..seen
            })
            .collect())
    }

    fn machine_limits(&self, now: Timestamp) -> Result<LimitsNow, Error> {
        Ok(match &self.policy.machine_file {
            Some(path) => LimitsNow::read(path, now)?,
            None => LimitsNow::default(),
        })
    }

    fn end_by_themselves(&self, limits: &LimitsNow) -> Vec<EndsByItself> {
        let factorys = |limit: &Limit| match limit {
            Limit::MemoryReserve => Some(self.policy.memory_reserve),
            Limit::Slot(name) => self.policy.slots.get(name).copied().map(u64::from),
        };
        limits
            .for_a_while
            .iter()
            .map(|(limit, set)| EndsByItself {
                limit: limit.clone(),
                until: set.until,
                then: limit.value_in(&limits.lasting).or_else(|| factorys(limit)),
            })
            .collect()
    }

    pub fn launch(&mut self, request: &Request, actor: &str, now: Timestamp) -> Result<Job, Error> {
        self.launch_heard_by(request, Runs::ToItsEnd, actor, None, now)
    }

    pub fn launch_until_stopped(
        &mut self,
        request: &Request,
        actor: &str,
        now: Timestamp,
    ) -> Result<Job, Error> {
        self.launch_heard_by(request, Runs::UntilStopped, actor, None, now)
    }

    pub fn launch_or_wait(
        &mut self,
        request: &Request,
        actor: &str,
        wait: &mut WaitForRoom<'_>,
        now: Timestamp,
    ) -> Result<Job, Error> {
        wait.still_asks()?;
        self.launch_heard_by(request, Runs::ToItsEnd, actor, Some(wait), now)
    }

    fn launch_heard_by(
        &mut self,
        request: &Request,
        runs: Runs,
        actor: &str,
        mut wait: Option<&mut WaitForRoom<'_>>,
        now: Timestamp,
    ) -> Result<Job, Error> {
        self.room_read.set(None);
        let asked = os::call_began();
        let (request, slot_use) = match self.uses_slots(request, now) {
            Ok((request, slot_use)) => (request, slot_use),
            Err(error) => return Err(turned_away(request, wait, error, now)),
        };
        let request = &*request;
        let admitted = self.admit((request, &slot_use), runs, wait.as_deref_mut(), now);
        let launched_at = later_by_whole_seconds(now, asked.elapsed());
        if let Some(wait) = wait.as_deref_mut() {
            wait.read(self.room_read.take());
        }
        let admitted = match admitted {
            Ok(admitted) => admitted,
            Err(error) => return Err(turned_away(request, wait, error, now)),
        };
        if let Some(wait) = wait.as_deref_mut()
            && let Some(why) = wait.withdrawn()
        {
            wait.leave(&why, now);
            return Err(Error::Withdrawn(why));
        }
        let recorded = self.record((request, &slot_use), runs, admitted, actor, launched_at);
        let Recorded {
            job,
            spec,
            reservation,
            admission,
        } = match recorded {
            Ok(recorded) => recorded,
            Err(error) => return Err(turned_away(request, wait, error, now)),
        };
        if let Some(wait) = wait {
            wait.admitted(&job, now)?;
        }
        drop(admission);
        match self.os.start(&spec) {
            Ok(()) => {
                if let Some(reservation) = reservation {
                    reservation.loaded();
                }
                self.launched_unless_it_ended_meanwhile(job.id)
            }
            Err(error) => {
                let why = format!("launch_failed: {error}");
                let outcome = Outcome {
                    ending: Ending::from(Ended::Lost { why }),
                    ended_at: launched_at,
                    launch_failed_on: LaunchFailedOn::of(self.os, &spec, &error),
                };
                let lost = self.apply(
                    &job,
                    Event::LaunchFailed,
                    actor,
                    &error.to_string(),
                    Some(outcome),
                    launched_at,
                );
                drop(reservation);
                lost
            }
        }
    }

    fn launched_unless_it_ended_meanwhile(&self, id: JobId) -> Result<Job, Error> {
        let job = load_job(self.store.sql()?, id)?;
        if job.state.is_final() {
            self.forget(&job);
        }
        Ok(job)
    }

    pub fn under_another_runner(&self, job: &Job) -> Option<UnderAnotherRunner> {
        if job.state.is_final() {
            return None;
        }
        job.under_another_runner_than(self.os)
    }

    pub fn refuse_one_under_another_runner(&self, job: &Job) -> Result<(), Error> {
        match self.under_another_runner(job) {
            Some(under) => Err(Error::UnderAnotherRunner { id: job.id, under }),
            None => Ok(()),
        }
    }

    fn forget(&self, job: &Job) {
        let stop_timeout = std::time::Duration::try_from(job.spec.stop_timeout).ok();
        if let Err(error) = self.os.forget(&job.name, stop_timeout) {
            tracing::warn!(
                name: "job.forget_failed",
                machine = State::NAME,
                id = job.id.0,
                name = job.name.as_str(),
                why = %error,
                "job.forget_failed"
            );
        }
    }

    fn admit(
        &self,
        (request, slot_use): (&Request, &SlotUse),
        runs: Runs,
        wait: Option<&mut WaitForRoom<'_>>,
        now: Timestamp,
    ) -> Result<Admitted, Error> {
        if let Some(bad) = request.slots.iter().find(|slot| !is_slot_name(slot)) {
            return Err(Error::BadSlot(bad.clone()));
        }
        refuse_a_taken_tag(self.store.sql()?, request)?;
        let launched_by = store::told_build(self.store.sql()?)?;
        let cpu_weight = if request.merge_check {
            self.machine_limits(now)?
                .in_effect
                .cpu_weight_of_a_merge_check()
        } else {
            self.policy.cpu_weight
        };
        let mut earlier = match request.memory_needed {
            Some(_) => earlier_runs(self.store.sql()?, &request.command)?,
            None => EarlierRuns::default(),
        };
        let mut size = Size::of(request.memory_needed, earlier.peak);
        let no_room = |size: &Size,
                       slots: &[String],
                       room: Room,
                       standing: Standing,
                       lock_busy: Option<String>| {
            Box::new(NoRoom {
                needed: request.memory_needed,
                expected: size.expected().cloned(),
                slots: slots.to_vec(),
                room,
                standing,
                lock_busy,
            })
        };
        let refused = |size: &Size, room: Room, standing: Standing, lock_busy: Option<String>| {
            Error::NoRoom(no_room(size, &request.slots, room, standing, lock_busy))
        };
        let without_promises = |disk, unseen: Option<String>| Room {
            disk,
            available: Memory::Unknown {
                why: unseen
                    .clone()
                    .unwrap_or_else(|| String::from("it was not read for this job")),
            },
            memory_pressure: None,
            memory_limit: None,
            reserve: self.policy.memory_reserve,
            promised: Vec::new(),
            in_use_by_jobs: 0,
            slots: Vec::new(),
            line: Vec::new(),
            unseen,
            end_by_themselves: Vec::new(),
        };
        let takes_slots = !request.slots.is_empty();
        let declares_none = request.memory_needed.is_none();
        if declares_none && !takes_slots {
            let disk = DiskSpace::read(self.store, self.os);
            if disk.refuses() {
                return Err(refused(
                    &size,
                    without_promises(disk, None),
                    Standing::default(),
                    None,
                ));
            }
            if runs == Runs::UntilStopped || !self.memory_is_held_for_a_check(now) {
                return Ok(Admitted {
                    admission: None,
                    earlier,
                    size,
                    cpu_weight,
                    launched_by,
                });
            }
        }
        let admission = self.os.admission().map_err(|not_admitted| {
            let disk = DiskSpace::read(self.store, self.os);
            match not_admitted {
                NotAdmitted::LockBusy { why } => refused(
                    &size,
                    without_promises(disk, None),
                    Standing::default(),
                    Some(why),
                ),
                NotAdmitted::Unreachable(unreachable) => refused(
                    &size,
                    without_promises(disk, Some(unreachable.why)),
                    Standing::default(),
                    None,
                ),
            }
        })?;
        let room = self.room_under(Some(&admission), now)?;
        if declares_none && room.holds_memory_for_a_check() {
            earlier = earlier_runs(self.store.sql()?, &request.command)?;
            size = match slot_use {
                SlotUse::Holds(_) => Size::OfAHold,
                SlotUse::WhileItRuns | SlotUse::Inside(_) => Size::of(None, earlier.peak),
            };
        }
        if let TakesSlots::InsideHold(id) = self.takes_slots
            && room.lacks_hold(slot_use)
        {
            return Err(Error::HoldOver(id));
        }
        let request = &Request {
            slots: room.slots_to_ask_for(request, slot_use),
            ..request.clone()
        };
        let before = wait
            .as_deref()
            .map(WaitForRoom::asked_before)
            .unwrap_or_default();
        let asking = Asking::of(request, &self.prefix, before, &room.line, now);
        let standing = room.standing(&asking, &size, &request.slots);
        if room.refuses(size.declared(), &request.slots) || standing.lets_others_go_first() {
            let no_room = no_room(&size, &request.slots, room, standing, None);
            if let Some(wait) = wait {
                wait.stands_in_line(
                    &admission,
                    asking.refused(request, earlier.peak, &no_room, now),
                );
            }
            return Err(Error::NoRoom(no_room));
        }
        took_up_its_rested_place(&admission, &room.line, &asking);
        for slot in &request.slots {
            if room.slot(slot).capacity.is_none() {
                tracing::warn!(name: "job.slot_has_no_limit", slot, mend = format!("machine set slots.{slot} 1 lets one job at a time take it"), "job.slot_has_no_limit");
            }
        }
        let is_counted = size.expected().is_some() || takes_slots;
        Ok(Admitted {
            admission: is_counted.then_some(admission),
            earlier,
            size,
            cpu_weight,
            launched_by,
        })
    }

    fn memory_is_held_for_a_check(&self, now: Timestamp) -> bool {
        self.line()
            .is_ok_and(|line| any_memory_is_held(&still_in_line(line, None, now)))
    }

    fn record(
        &mut self,
        (request, slot_use): (&Request, &SlotUse),
        runs: Runs,
        admitted: Admitted,
        actor: &str,
        now: Timestamp,
    ) -> Result<Recorded, Error> {
        let temporary = self
            .own_tmpdir
            .then(os::new_job_tmpdir)
            .transpose()
            .map_err(Error::TemporaryFolder)?;
        let mut env = request.env.clone();
        if let Some(dir) = &temporary {
            env.insert(
                String::from("TMPDIR"),
                dir.path().to_string_lossy().into_owned(),
            );
        }
        let change = self.store.change()?;
        refuse_a_taken_tag(change.sql(), request)?;
        change.sql().execute(
            "INSERT INTO job (name, tag, state, spec, launched_at) VALUES ('', ?1, ?2, '{}', ?3)",
            params![
                request.tag,
                State::INITIAL.to_string(),
                now.as_millisecond()
            ],
        )?;
        let id = JobId(change.sql().last_insert_rowid());
        let name = JobName::new(format!("{}{}", self.prefix, id.0))?;
        let output: PathBuf = output_in(&request.output_dir, id);
        let stored = StoredSpec {
            launched_by: admitted.launched_by,
            runner: Some(os::runner_in_a_word(self.os).to_owned()),
            command: request.command.clone(),
            dir: request.dir.clone(),
            output: output.clone(),
            memory_max: request.memory_max,
            memory_needed: request.memory_needed,
            slots: request.slots.clone(),
            held_for: match slot_use {
                SlotUse::Holds(held_for) => Some(held_for.clone()),
                SlotUse::WhileItRuns | SlotUse::Inside(_) => None,
            },
            inside_hold: match slot_use {
                SlotUse::Inside(hold) => Some(hold.clone()),
                SlotUse::WhileItRuns | SlotUse::Holds(_) => None,
            },
            cpu_weight: admitted.cpu_weight,
            stop_timeout: SignedDuration::try_from(request.stop_timeout)
                .unwrap_or(SignedDuration::MAX),
            time_limit: request.time_limit,
            env_names: env.keys().cloned().collect(),
            own_tmpdir: temporary
                .as_ref()
                .and_then(|dir| dir.path().file_name())
                .map(|name| name.to_string_lossy().into_owned()),
            added_to_path: self.os.path_for_a_job(&env).added,
            sandbox: request.sandbox.clone(),
            env_sha256: request.sandbox.as_ref().map(|_| env_sha256(&env)),
        };
        change.sql().execute(
            "UPDATE job SET name = ?1, spec = ?2 WHERE id = ?3",
            params![name.as_str(), serde_json::to_string(&stored)?, id.0],
        )?;
        let expected = admitted.size.expected();
        let spec = JobSpec {
            name: name.clone(),
            command: request.command.clone(),
            dir: request.dir.clone(),
            env,
            output,
            memory_max: request.memory_max,
            memory_needed: request
                .memory_needed
                .or(expected.map(|expected| expected.size)),
            memory_earlier_peak: admitted.earlier.peak,
            memory_earlier_curve: admitted.earlier.curve.clone(),
            launched_at: now,
            slots: request.slots.clone(),
            slot_use: slot_use.clone(),
            cpu_weight: admitted.cpu_weight,
            stop_timeout: request.stop_timeout,
            time_limit: request
                .time_limit
                .and_then(|limit| std::time::Duration::try_from(limit).ok()),
            until_stopped: runs == Runs::UntilStopped,
            keeps_awake: self.keeps_awake,
            sandbox: request.sandbox.clone(),
        };
        let reservation = admitted
            .admission
            .as_ref()
            .map(|admission| Reservation::under(admission, &spec))
            .transpose()
            .map_err(|unreachable| Error::NotReserved(unreachable.why))?;
        let job = load_job(change.sql(), id)?;
        change.commit()?;
        if let Some(dir) = temporary {
            let _kept_until_the_job_ends = dir.keep();
        }
        tracing::info!(
            name: "job.launched",
            machine = State::NAME,
            id = id.0,
            name = name.as_str(),
            tag = request.tag,
            actor,
            argv = os::logged_argv(&request.command),
            dir = %request.dir.display(),
            memory_needed = request.memory_needed,
            memory_size = expected.map(|expected| expected.size),
            memory_margin = expected.map(|expected| expected.margin),
            memory_basis = expected.map(|expected| expected.why()),
            slots = request.slots.join(","),
            env_names = stored.env_names.join(","),
            held_for = stored.held_for.as_ref().map(tracing::field::display),
            inside_hold = stored.inside_hold.as_ref().map(tracing::field::display),
            cpu_weight = admitted.cpu_weight,
            fenced = request.sandbox.is_some(),
            "job.launched"
        );
        Ok(Recorded {
            job,
            spec,
            reservation,
            admission: admitted.admission,
        })
    }

    pub fn observe(&mut self, id: JobId, now: Timestamp) -> Result<Job, Error> {
        let job = load_job(self.store.sql()?, id)?;
        if job.state.is_final() {
            self.stop_following(job.id);
            return Ok(job);
        }
        let began = os::call_began();
        let observed = job.observed_by(self.os);
        let took = began.elapsed();
        if let Err(error) = follow::keep_held_peak(self.os, &job, &observed, now) {
            follow::unrecorded(job.id, &error);
        }
        let followed = self.follow_on(&job, &observed, now)?;
        if let Err(error) = follow::read(self.store.sql()?, &job, &observed, took, now) {
            self.unrecorded(job.id, &error);
        }
        if !followed.is_recorded {
            return Ok(followed.job);
        }
        let followed = followed.job;
        if matches!(observed, Observed::Running { .. }) && !followed.state.is_final() {
            self.follow_folder_wait(&followed, now);
        }
        if followed.state.is_final() {
            self.stop_following(followed.id);
        }
        Ok(followed)
    }

    fn unrecorded(&mut self, id: JobId, error: &Error) {
        if let Error::Sqlite(error) = error {
            self.store.goes_on_after(error);
        }
        follow::unrecorded(id, error);
    }

    fn follow_folder_wait(&mut self, job: &Job, now: Timestamp) {
        let seen = match self.os.waits_for_folder(&job.name) {
            Ok(seen) => seen,
            Err(why) => {
                tracing::warn!(
                    name: "job.folder_wait_unread",
                    id = job.id.0,
                    name = job.name.as_str(),
                    why,
                    "job.folder_wait_unread"
                );
                return;
            }
        };
        if let Err(error) = folder_wait::hear(self.store, job.id, seen.as_ref(), now) {
            self.unrecorded(job.id, &error);
        }
    }

    pub fn folder_waits(&self) -> Result<Vec<FolderWait>, Error> {
        folder_wait::open(self.store.sql()?)
    }

    pub fn folder_wait(&self, id: JobId) -> Result<Option<FolderWait>, Error> {
        folder_wait::open_of(self.store.sql()?, id)
    }

    pub fn waited_for_folders(&self, id: JobId, now: Timestamp) -> Result<SignedDuration, Error> {
        folder_wait::waited(self.store.sql()?, id, now)
    }

    pub fn asleep(&self, job: &Job) -> SignedDuration {
        job.asleep(self.os)
    }

    pub fn ran_so_far(&self, job: &Job, now: Timestamp) -> SignedDuration {
        job.ran_so_far(self.os, now)
    }

    pub fn stop_following(&self, id: JobId) {
        let stopped = self
            .store
            .sql()
            .map_err(Error::from)
            .and_then(|conn| follow::stop(conn, id));
        if let Err(error) = stopped {
            follow::unrecorded(id, &error);
        }
    }

    fn follow_on(
        &mut self,
        job: &Job,
        observed: &Observed,
        now: Timestamp,
    ) -> Result<Followed, Error> {
        let since_launch = now.duration_since(job.launched_at);
        match next_event(job.state, observed, since_launch, &self.policy) {
            None => {
                if job.state == State::Stopping {
                    self.ask_to_stop(job);
                }
                Ok(Followed::recorded(job.clone()))
            }
            Some(Event::Unknown) => {
                step(job.state, Event::Unknown)?;
                tracing::warn!(
                    name: "job.unknown",
                    machine = State::NAME,
                    id = job.id.0,
                    name = job.name.as_str(),
                    why = decide::seen(observed),
                    "job.unknown"
                );
                Ok(Followed::recorded(job.clone()))
            }
            Some(event) => {
                let event = match (event, job.spec.time_limit) {
                    (Event::PastItsLimit, Some(limit)) if reached(job, limit, observed, now) => {
                        Event::PastItsLimit
                    }
                    (Event::PastItsLimit, _) => Event::Exited,
                    (event, _) => event,
                };
                let note = match (event, job.spec.time_limit) {
                    (Event::LaunchTimedOut, _) => {
                        format!("no start within {:#}", self.policy.launch_timeout)
                    }
                    (Event::PastItsLimit, Some(limit)) => {
                        format!("the OS stopped it at its limit of {limit:#}")
                    }
                    _ => decide::seen(observed),
                };
                let held_peak =
                    |ended_at| follow::held_peak_of_the_whole_run(self.os, job, ended_at);
                let mut outcome = outcome(event, observed, now, held_peak);
                if let Some(outcome) = &mut outcome
                    && !outcome.ending.succeeded()
                {
                    outcome.ending.full_disk = Some(self.disk()).filter(DiskSpace::refuses);
                }
                let as_seen = Job {
                    state: step(job.state, event)?,
                    ended_at: outcome.as_ref().map(|outcome| outcome.ended_at),
                    ending: outcome.as_ref().map(|outcome| outcome.ending.clone()),
                    ..job.clone()
                };
                match self.apply(job, event, JOBS_ACTOR, &note, outcome, now) {
                    Err(Error::Sqlite(error)) if self.store.goes_on_after(&error) => Ok(Followed {
                        job: as_seen,
                        is_recorded: false,
                    }),
                    applied => applied.map(Followed::recorded),
                }
            }
        }
    }

    pub fn stop(
        &mut self,
        id: JobId,
        actor: &str,
        note: &str,
        now: Timestamp,
    ) -> Result<AfterStop, Error> {
        self.stop_noting(id, actor, note, json!({}), now)
    }

    pub fn may_still_start(&self, job: &Job, now: Timestamp) -> Result<bool, Error> {
        let start_unseen = matches!(
            job.state,
            State::Launching | State::Stopping | State::Stopped
        ) && !has_seen(self.store.sql()?, job.id, Event::Started)?;
        Ok(start_unseen && now.duration_since(job.launched_at) <= self.policy.launch_timeout)
    }

    pub fn stop_if_it_started_late(&self, id: JobId) -> Result<bool, Error> {
        let job = load_job(self.store.sql()?, id)?;
        match job.observed_by(self.os) {
            Observed::Absent | Observed::Unknown { .. } => return Ok(false),
            Observed::NotStarted
            | Observed::Starting
            | Observed::Running { .. }
            | Observed::Ended(_)
            | Observed::Lost { .. } => {}
        }
        if job.state.is_final() {
            self.forget(&job);
        } else {
            self.ask_to_stop(&job);
        }
        Ok(true)
    }

    pub fn stop_within_reach(
        &mut self,
        id: JobId,
        actor: &str,
        note: &str,
        now: Timestamp,
    ) -> Result<AfterStop, Error> {
        self.refuse_one_under_another_runner(&load_job(self.store.sql()?, id)?)?;
        self.stop(id, actor, note, now)
    }

    pub fn stop_or_refuse(
        &mut self,
        id: JobId,
        actor: &str,
        note: &str,
        now: Timestamp,
    ) -> Result<Job, Error> {
        let AfterStop { job, asked } = self.stop_within_reach(id, actor, note, now)?;
        match job.ending {
            _ if asked => Ok(job),
            Some(ending) => Err(Error::AlreadyEnded {
                id,
                ended: ending.ended,
            }),
            None => Err(Error::AlreadyStopping(id)),
        }
    }

    pub fn stop_past_limit(
        &mut self,
        id: JobId,
        actor: &str,
        note: &str,
        time_limit: SignedDuration,
        now: Timestamp,
    ) -> Result<AfterStop, Error> {
        self.stop_noting(id, actor, note, json!({ PAST_ITS_LIMIT: time_limit }), now)
    }

    pub fn stop_unreachable(
        &mut self,
        id: JobId,
        actor: &str,
        note: &str,
        words: &str,
        now: Timestamp,
    ) -> Result<AfterStop, Error> {
        self.stop_noting(id, actor, note, json!({ PROVIDER_UNREACHABLE: words }), now)
    }

    fn stop_noting(
        &mut self,
        id: JobId,
        actor: &str,
        note: &str,
        detail: Value,
        now: Timestamp,
    ) -> Result<AfterStop, Error> {
        let mut change = self.store.change()?;
        let job = load_job(change.sql(), id)?;
        if job.state.on(Event::Stop).is_none() {
            return Ok(AfterStop { job, asked: false });
        }
        let to = change.transition(job.id.0, job.state, Event::Stop, actor, note, detail, now)?;
        change.sql().execute(
            "UPDATE job SET state = ?1 WHERE id = ?2",
            params![to.to_string(), job.id.0],
        )?;
        let stopping = load_job(change.sql(), job.id)?;
        change.commit()?;
        self.ask_to_stop(&stopping);
        Ok(AfterStop {
            job: stopping,
            asked: true,
        })
    }

    pub fn observe_all(&mut self, now: Timestamp) -> Result<Vec<Job>, Error> {
        let live: Vec<JobId> = self
            .list(None)?
            .into_iter()
            .filter(|job| !job.state.is_final())
            .map(|job| job.id)
            .collect();
        live.into_iter().map(|id| self.observe(id, now)).collect()
    }

    pub fn end_unseen(&mut self, why: &str, now: Timestamp) -> Result<Vec<Job>, Error> {
        let mut ended = Vec::new();
        for job in self.list(None)? {
            let (event, how) = match job.state {
                State::Launching => (Event::LaunchTimedOut, lost(why)),
                State::Running => (Event::Vanished, lost(why)),
                State::Stopping => (Event::Gone, Ended::Stopped),
                State::Exited | State::Stopped | State::Killed | State::Lost => continue,
            };
            let outcome = Outcome {
                ending: Ending::from(how),
                ended_at: now,
                launch_failed_on: None,
            };
            let (after, outcome) =
                self.recorded(&job, event, JOBS_ACTOR, why, Some(outcome), now)?;
            if let Some(outcome) = &outcome {
                log_ended(&after, outcome);
            }
            ended.push(after);
        }
        Ok(ended)
    }

    pub fn sweep(&mut self) -> Result<Vec<JobName>, Error> {
        let mut swept = Vec::new();
        let names = self.os.names(&self.prefix)?;
        for (at, name) in names.iter().enumerate() {
            let row: Option<(String, String)> = self
                .store
                .sql()?
                .query_row(
                    "SELECT state, spec FROM job WHERE name = ?1",
                    params![name.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let live = row.as_ref().is_some_and(|(state, _)| {
                State::from_str(state).map_or(true, |state| !state.is_final())
            });
            if live {
                continue;
            }
            let stop_timeout = row
                .and_then(|(_, spec)| serde_json::from_str::<StoredSpec>(&spec).ok())
                .and_then(|spec| std::time::Duration::try_from(spec.stop_timeout).ok());
            match self.os.forget(name, stop_timeout) {
                Ok(()) => {
                    tracing::info!(
                        name: "job.swept",
                        machine = State::NAME,
                        name = name.as_str(),
                        "job.swept"
                    );
                    swept.push(name.clone());
                }
                Err(ForgetError::Failed { why, .. }) => {
                    tracing::warn!(
                        name: "job.forget_failed",
                        machine = State::NAME,
                        name = name.as_str(),
                        why,
                        "job.forget_failed"
                    );
                }
                Err(ForgetError::NoAnswer { why, .. }) => {
                    tracing::warn!(
                        name: "job.sweep_gave_up",
                        machine = State::NAME,
                        name = name.as_str(),
                        why,
                        not_looked_at = names.len() - at - 1,
                        "job.sweep_gave_up: the service manager gave no answer, so this sweep asks it nothing more"
                    );
                    break;
                }
            }
        }
        Ok(swept)
    }

    pub fn list(&self, state: Option<State>) -> Result<Vec<Job>, Error> {
        let conn = self.store.sql()?;
        let rows: Vec<JobRow> = match state {
            Some(state) => conn
                .prepare_cached(&format!(
                    "SELECT {JOB_COLUMNS} FROM job WHERE state = ?1 ORDER BY id"
                ))?
                .query_map(params![state.to_string()], JobRow::read)?
                .collect::<Result<_, _>>()?,
            None => conn
                .prepare_cached(&format!("SELECT {JOB_COLUMNS} FROM job ORDER BY id"))?
                .query_map([], JobRow::read)?
                .collect::<Result<_, _>>()?,
        };
        rows.into_iter().map(JobRow::into_job).collect()
    }

    pub fn by_tag(&self, tag: &str) -> Result<Option<Job>, Error> {
        by_tag(self.store.sql()?, tag)
    }

    pub fn launched_since(&self, since: Timestamp) -> Result<Vec<Job>, Error> {
        let rows: Vec<JobRow> = self
            .store
            .sql()?
            .prepare_cached(&format!(
                "SELECT {JOB_COLUMNS} FROM job WHERE launched_at >= ?1 ORDER BY id"
            ))?
            .query_map(params![since.as_millisecond()], JobRow::read)?
            .collect::<Result<_, _>>()?;
        rows.into_iter().map(JobRow::into_job).collect()
    }

    pub fn lengths_of_good_runs_before(&self, job: &Job) -> Result<Vec<SignedDuration>, Error> {
        let Some(program) = job.spec.command.first() else {
            return Ok(Vec::new());
        };
        let conn = self.store.sql()?;
        let mut statement = conn.prepare_cached(
            "SELECT json_extract(spec, '$.command'),
               max(ended_at - launched_at - coalesce(json_extract(ending, '$.asleep_ms'), 0) - coalesce(
                 (SELECT sum(waited.ended_at - waited.started_at) FROM job_folder_wait AS waited
                  WHERE waited.job = job.id), 0), 0)
             FROM job
             WHERE ended_at <= ?1
               AND json_extract(ending, '$.how') = 'exited'
               AND json_extract(ending, '$.code') = 0
               AND json_extract(spec, '$.command[0]') = ?2
               AND json_array_length(spec, '$.command') = ?3
             ORDER BY ended_at DESC, id DESC",
        )?;
        let rows = statement.query_map(
            params![
                job.launched_at.as_millisecond(),
                program,
                i64::try_from(job.spec.command.len()).unwrap_or(i64::MAX)
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )?;
        let mut lengths = Vec::new();
        for row in rows {
            let (argv, ran_ms) = row?;
            if serde_json::from_str::<Vec<String>>(&argv).is_ok_and(|argv| argv == job.spec.command)
            {
                lengths.push(SignedDuration::from_millis(ran_ms));
                if lengths.len() == EARLIER_RUNS {
                    break;
                }
            }
        }
        Ok(lengths)
    }

    pub fn by_name(&self, name: &os::JobName) -> Result<Option<Job>, Error> {
        self.store
            .sql()?
            .query_row(
                &format!("SELECT {JOB_COLUMNS} FROM job WHERE name = ?1"),
                params![name.as_str()],
                JobRow::read,
            )
            .optional()?
            .map(JobRow::into_job)
            .transpose()
    }

    pub fn tagged_from(&self, prefix: &str) -> Result<Vec<Job>, Error> {
        jobs_tagged_from(self.store.sql()?, prefix)
    }

    pub fn show(&self, id: JobId) -> Result<(Job, Vec<Transition>), Error> {
        let job = load_job(self.store.sql()?, id)?;
        let transitions = self.store.transitions(State::NAME, id.0)?;
        Ok((job, transitions))
    }

    fn ask_to_stop(&self, job: &Job) {
        let asked = match job.under_another_runner_than(self.os) {
            Some(under) => Err(under.to_string()),
            None => self.os.stop(&job.name).map_err(|error| error.why),
        };
        if let Err(why) = asked {
            tracing::warn!(
                name: "job.stop_failed",
                machine = State::NAME,
                id = job.id.0,
                name = job.name.as_str(),
                why,
                "job.stop_failed"
            );
        }
    }

    fn apply(
        &mut self,
        seen: &Job,
        event: Event,
        actor: &str,
        note: &str,
        outcome: Option<Outcome>,
        now: Timestamp,
    ) -> Result<Job, Error> {
        let (after, outcome) = self.recorded(seen, event, actor, note, outcome, now)?;
        if let Some(outcome) = &outcome {
            log_ended(&after, outcome);
            self.forget(&after);
            remove_tmpdir(&after);
        }
        Ok(after)
    }

    fn recorded(
        &mut self,
        seen: &Job,
        event: Event,
        actor: &str,
        note: &str,
        outcome: Option<Outcome>,
        now: Timestamp,
    ) -> Result<(Job, Option<Outcome>), Error> {
        let mut change = self.store.change()?;
        let job = load_job(change.sql(), seen.id)?;
        if job.state != seen.state {
            return Ok((job, None));
        }
        let to = step(job.state, event)?;
        let outcome = to.is_final().then(|| {
            outcome.unwrap_or(Outcome {
                ending: Ending::from(Ended::Lost {
                    why: format!("{event} gave no ending"),
                }),
                ended_at: now,
                launch_failed_on: None,
            })
        });
        let mut detail = match &outcome {
            Some(outcome) => serde_json::to_value(&outcome.ending)?,
            None => json!({}),
        };
        if let (Event::PastItsLimit, Some(limit), Some(fields)) =
            (event, job.spec.time_limit, detail.as_object_mut())
        {
            fields.insert(String::from(PAST_ITS_LIMIT), serde_json::to_value(limit)?);
        }
        if let (Some((key, value)), Some(fields)) = (
            outcome
                .as_ref()
                .and_then(|outcome| outcome.launch_failed_on.as_ref())
                .map(LaunchFailedOn::detail),
            detail.as_object_mut(),
        ) {
            fields.insert(key.to_owned(), json!(value));
        }
        change.transition(job.id.0, job.state, event, actor, note, detail, now)?;
        if let Some(outcome) = &outcome {
            folder_wait::end_with(&mut change, &job, outcome.ended_at)?;
        }
        let ending = outcome
            .as_ref()
            .map(|outcome| serde_json::to_string(&outcome.ending))
            .transpose()?;
        change.sql().execute(
            "UPDATE job SET state = ?1, ended_at = ?2, ending = ?3 WHERE id = ?4",
            params![
                to.to_string(),
                outcome
                    .as_ref()
                    .map(|outcome| outcome.ended_at.as_millisecond()),
                ending,
                job.id.0
            ],
        )?;
        let after = load_job(change.sql(), job.id)?;
        change.commit()?;
        Ok((after, outcome))
    }
}

fn lost(why: &str) -> Ended {
    Ended::Lost {
        why: why.to_owned(),
    }
}

fn later_by_whole_seconds(now: Timestamp, waited: std::time::Duration) -> Timestamp {
    now.checked_add(std::time::Duration::from_secs(waited.as_secs()))
        .unwrap_or(now)
}

fn turned_away(
    request: &Request,
    wait: Option<&mut WaitForRoom<'_>>,
    error: Error,
    now: Timestamp,
) -> Error {
    match (&error, wait) {
        (Error::NoRoom(no_room), Some(wait)) => {
            if let Err(illegal) = wait.refused(request, no_room, now) {
                return illegal.into();
            }
        }
        (Error::NoRoom(no_room), None) => log_refused(request, no_room),
        (other, Some(wait)) => wait.leave(&other.to_string(), now),
        (_, None) => {}
    }
    error
}

fn log_refused(request: &Request, no_room: &NoRoom) {
    let room = &no_room.room;
    let incoming_margin = no_room
        .expected
        .as_ref()
        .map_or(0, |expected| expected.margin);
    tracing::info!(
        name: "job.refused",
        machine = State::NAME,
        argv = os::logged_argv(&request.command),
        dir = %request.dir.display(),
        tag = request.tag,
        memory_needed = request.memory_needed,
        memory_size = no_room.expected.as_ref().map(|expected| expected.size),
        memory_basis = no_room
            .expected
            .as_ref()
            .map(|expected| expected.why()),
        available = room.available.known(),
        reserve = room.reserve,
        held_back = room.held_for_others(),
        held_for_merge_checks = room.held_for_merge_checks(),
        margin = room.margin().max(incoming_margin),
        left = room.left_with(incoming_margin),
        slots = request.slots.join(","),
        why = %no_room,
        "job.refused"
    );
}

fn reached(job: &Job, limit: SignedDuration, observed: &Observed, now: Timestamp) -> bool {
    let ended_at = match observed {
        Observed::Ended(End {
            asleep: Some(_), ..
        }) => return true,
        Observed::Ended(end) => end.ended_at.unwrap_or(now),
        _ => now,
    };
    ended_at.duration_since(job.launched_at) >= limit
}

fn outcome(
    event: Event,
    observed: &Observed,
    now: Timestamp,
    held_peak: impl FnOnce(Timestamp) -> Option<u64>,
) -> Option<Outcome> {
    let end: Option<&End> = match observed {
        Observed::Ended(end) => Some(end),
        _ => None,
    };
    let ended = match (event, end) {
        (Event::Exited | Event::Oom, Some(end)) => Ended::from(end.how),
        (Event::Gone | Event::PastItsLimit, _) => Ended::Stopped,
        (Event::Vanished, _) => lost(match observed {
            Observed::Lost { why } => why,
            _ => "vanished",
        }),
        (Event::LaunchTimedOut, _) => lost("launch_timed_out"),
        _ => return None,
    };
    let ended_at = end.and_then(|end| end.ended_at).unwrap_or(now);
    Some(Outcome {
        ending: Ending {
            ended,
            memory_peak: end.and_then(|end| end.memory_peak),
            memory_held_peak: held_peak(ended_at),
            cpu_ns: end.and_then(|end| end.cpu_ns),
            asleep_ms: end
                .and_then(|end| end.asleep)
                .map(|asleep| u64::try_from(asleep.as_millis()).unwrap_or(u64::MAX)),
            full_disk: None,
        },
        ended_at,
        launch_failed_on: None,
    })
}

fn log_ended(job: &Job, outcome: &Outcome) {
    let (code, signal) = match outcome.ending.ended {
        Ended::Exited { code } => (Some(code), None),
        Ended::Signaled { signal } => (None, Some(signal)),
        _ => (None, None),
    };
    let run_ms = job
        .ran()
        .map(|ran| i64::try_from(ran.as_millis()).unwrap_or(i64::MAX));
    tracing::info!(
        name: "job.ended",
        machine = State::NAME,
        id = job.id.0,
        name = job.name.as_str(),
        state = %job.state,
        how = outcome.ending.ended.how(),
        code,
        signal,
        run_ms,
        memory_peak = outcome.ending.memory_peak,
        memory_held_peak = outcome.ending.memory_held_peak,
        cpu_ns = outcome.ending.cpu_ns,
        asleep_ms = outcome.ending.asleep_ms,
        full_disk = outcome.ending.full_disk.as_ref().map(tracing::field::display),
        "job.ended"
    );
}

#[derive(Default)]
struct EarlierRuns {
    peak: Option<EarlierPeak>,
    curve: Option<Curve>,
    looked_at: Vec<JobId>,
}

fn earlier_runs(conn: &Connection, command: &[String]) -> Result<EarlierRuns, Error> {
    let Some(program) = command.first() else {
        return Ok(EarlierRuns::default());
    };
    let mut statement = conn.prepare_cached(
        "SELECT json_extract(spec, '$.command'), json_extract(ending, '$.memory_peak'), json_extract(ending, '$.memory_held_peak'), id, launched_at, ended_at FROM job
         WHERE ending IS NOT NULL
           AND json_extract(ending, '$.memory_peak') IS NOT NULL
           AND json_extract(spec, '$.command[0]') = ?1
           AND json_array_length(spec, '$.command') = ?2
         ORDER BY ended_at DESC, id DESC",
    )?;
    let rows = statement.query_map(
        params![program, i64::try_from(command.len()).unwrap_or(i64::MAX)],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                EarlierRun {
                    peak_with_files: row.get(1)?,
                    held_peak: row.get(2)?,
                    minutes: RunMinutes {
                        job: JobId(row.get(3)?),
                        launched_at: row.get(4)?,
                        ended_at: row.get(5)?,
                    },
                },
            ))
        },
    )?;
    let mut runs = Vec::new();
    for row in rows {
        let (argv, run) = row?;
        let same = serde_json::from_str::<Vec<String>>(&argv).is_ok_and(|argv| argv == command);
        if same {
            runs.push(run);
            if runs.len() == EARLIER_RUNS {
                break;
            }
        }
    }
    let counts_files = runs.iter().all(|run| run.held_peak.is_none());
    let mut peaks = Vec::new();
    let mut minutes = Vec::new();
    for run in &runs {
        let peak = if counts_files {
            Some(run.peak_with_files)
        } else {
            run.held_peak
        };
        if let Some(peak) = peak {
            peaks.push(u64::try_from(peak).unwrap_or(0));
            minutes.extend(run.minutes.kept(conn, counts_files)?);
        }
    }
    Ok(EarlierRuns {
        peak: peaks.into_iter().max().map(|bytes| EarlierPeak {
            bytes,
            counts_files,
        }),
        curve: Curve::of(minutes),
        looked_at: runs.iter().map(|run| run.minutes.job).collect(),
    })
}

struct EarlierRun {
    peak_with_files: i64,
    held_peak: Option<i64>,
    minutes: RunMinutes,
}

struct RunMinutes {
    job: JobId,
    launched_at: i64,
    ended_at: Option<i64>,
}

impl RunMinutes {
    fn kept(&self, conn: &Connection, counts_files: bool) -> Result<Vec<(u32, u64)>, Error> {
        let minute_of = |ms: i64| {
            Timestamp::from_millisecond(ms)
                .map(memory_minute)
                .unwrap_or(i64::MAX)
        };
        let launched = minute_of(self.launched_at);
        let ended = self.ended_at.map_or(i64::MAX, minute_of);
        let mut statement = conn.prepare_cached(
            "SELECT minute, iif(?2, most, held) AS bytes FROM job_memory
             WHERE job = ?1 AND bytes IS NOT NULL ORDER BY minute",
        )?;
        let kept = statement
            .query_map(params![self.job.0, counts_files], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<(i64, i64)>, _>>()?;
        let followed_from_launch = kept
            .first()
            .is_some_and(|(minute, _)| *minute <= launched.saturating_add(1));
        let followed_to_end = kept
            .last()
            .is_some_and(|(minute, _)| *minute >= ended.saturating_sub(1));
        let every_minute = kept.windows(2).all(|pair| pair[1].0 == pair[0].0 + 1);
        if !(followed_from_launch && followed_to_end && every_minute) {
            return Ok(Vec::new());
        }
        Ok(kept
            .into_iter()
            .filter_map(|(minute, most)| {
                Some((
                    u32::try_from(minute.checked_sub(launched)?).ok()?,
                    u64::try_from(most).ok()?,
                ))
            })
            .collect())
    }
}

fn by_name(conn: &Connection, name: &JobName) -> Result<Option<Job>, Error> {
    conn.query_row(
        &format!("SELECT {JOB_COLUMNS} FROM job WHERE name = ?1"),
        params![name.as_str()],
        JobRow::read,
    )
    .optional()?
    .map(JobRow::into_job)
    .transpose()
}

const JOB_COLUMNS: &str = "id, name, tag, state, spec, launched_at, ended_at, ending";

fn by_tag(conn: &Connection, tag: &str) -> Result<Option<Job>, Error> {
    conn.query_row(
        &format!("SELECT {JOB_COLUMNS} FROM job WHERE tag = ?1"),
        params![tag],
        JobRow::read,
    )
    .optional()?
    .map(JobRow::into_job)
    .transpose()
}

fn refuse_a_taken_tag(conn: &Connection, request: &Request) -> Result<(), Error> {
    let Some(tag) = &request.tag else {
        return Ok(());
    };
    match by_tag(conn, tag)? {
        Some(job) => Err(Error::TagTaken {
            tag: tag.clone(),
            job: job.id,
        }),
        None => Ok(()),
    }
}

pub const PAST_ITS_LIMIT: &str = "past_its_limit";
pub const PROVIDER_UNREACHABLE: &str = "provider_unreachable";
pub const PROGRAM_MISSING: &str = "program_missing";
pub const MANAGER_UNREACHABLE: &str = "manager_unreachable";

pub fn program_missing(conn: &Connection, job: &Job) -> Result<Option<String>, Error> {
    let never_executed = matches!(
        job.ending.as_ref().map(|ending| &ending.ended),
        Some(Ended::Exited {
            code: os::NOT_EXECUTED_EXIT
        })
    ) && std::fs::metadata(&job.spec.output)
        .map_or(true, |output| output.len() == 0);
    if never_executed {
        return Ok(job.spec.command.first().cloned());
    }
    stop_detail(conn, job.id, PROGRAM_MISSING)
}

pub fn launch_went_unanswered(conn: &Connection, id: JobId) -> Result<bool, Error> {
    Ok(has_seen(conn, id, Event::LaunchTimedOut)?
        || stop_detail(conn, id, MANAGER_UNREACHABLE)?.is_some())
}

pub fn never_started(conn: &Connection, id: JobId) -> Result<bool, Error> {
    Ok(has_seen(conn, id, Event::LaunchTimedOut)? || has_seen(conn, id, Event::LaunchFailed)?)
}

fn has_seen(conn: &Connection, id: JobId, event: Event) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM transition WHERE machine = ?1 AND subject = ?2 AND event = ?3)",
        params![State::NAME, id.0, event.to_string()],
        |row| row.get(0),
    )?)
}

pub fn stopped_unreachable(conn: &Connection, id: JobId) -> Result<Option<String>, Error> {
    stop_detail(conn, id, PROVIDER_UNREACHABLE)
}

fn stop_detail(conn: &Connection, id: JobId, key: &str) -> Result<Option<String>, Error> {
    Ok(conn
        .query_row(
            "SELECT json_extract(detail, '$.' || ?3) FROM transition
             WHERE machine = ?1 AND subject = ?2 AND event IN (?4, ?5, ?6)
               AND json_extract(detail, '$.' || ?3) IS NOT NULL
             ORDER BY id LIMIT 1",
            params![
                State::NAME,
                id.0,
                key,
                Event::Stop.to_string(),
                Event::PastItsLimit.to_string(),
                Event::LaunchFailed.to_string()
            ],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn stopped_past_limit(conn: &Connection, id: JobId) -> Result<Option<SignedDuration>, Error> {
    stop_detail(conn, id, PAST_ITS_LIMIT)?
        .map(|text| {
            text.parse().map_err(|_| Error::Corrupt {
                id,
                column: "transition.detail",
                value: text,
            })
        })
        .transpose()
}

pub fn jobs_tagged_from(conn: &Connection, prefix: &str) -> Result<Vec<Job>, Error> {
    let rows: Vec<JobRow> = conn
        .prepare_cached(&format!(
            "SELECT {JOB_COLUMNS} FROM job WHERE substr(tag, 1, length(?1)) = ?1 ORDER BY id"
        ))?
        .query_map(params![prefix], JobRow::read)?
        .collect::<Result<_, _>>()?;
    rows.into_iter().map(JobRow::into_job).collect()
}

pub fn load_job(conn: &Connection, id: JobId) -> Result<Job, Error> {
    conn.query_row(
        &format!("SELECT {JOB_COLUMNS} FROM job WHERE id = ?1"),
        params![id.0],
        JobRow::read,
    )
    .optional()?
    .ok_or(Error::NoSuchJob(id))?
    .into_job()
}

struct JobRow {
    id: i64,
    name: String,
    tag: Option<String>,
    state: String,
    spec: String,
    launched_at: i64,
    ended_at: Option<i64>,
    ending: Option<String>,
}

impl JobRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<JobRow> {
        Ok(JobRow {
            id: row.get(0)?,
            name: row.get(1)?,
            tag: row.get(2)?,
            state: row.get(3)?,
            spec: row.get(4)?,
            launched_at: row.get(5)?,
            ended_at: row.get(6)?,
            ending: row.get(7)?,
        })
    }

    fn into_job(self) -> Result<Job, Error> {
        let id = JobId(self.id);
        let corrupt = |column: &'static str, value: String| Error::Corrupt { id, column, value };
        let timestamp = |column: &'static str, ms: i64| {
            Timestamp::from_millisecond(ms).map_err(|_| corrupt(column, ms.to_string()))
        };
        Ok(Job {
            id,
            name: JobName::new(self.name.clone()).map_err(|_| corrupt("name", self.name))?,
            tag: self.tag,
            state: State::from_str(&self.state).map_err(|_| corrupt("state", self.state))?,
            spec: serde_json::from_str(&self.spec).map_err(|_| corrupt("spec", self.spec))?,
            launched_at: timestamp("launched_at", self.launched_at)?,
            ended_at: self
                .ended_at
                .map(|ms| timestamp("ended_at", ms))
                .transpose()?,
            ending: self
                .ending
                .map(|text| {
                    serde_json::from_str::<Value>(&text)
                        .and_then(serde_json::from_value)
                        .map_err(|_| corrupt("ending", text))
                })
                .transpose()?,
        })
    }
}
