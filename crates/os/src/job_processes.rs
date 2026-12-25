use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Error;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process, kill_process_group};

use crate::machine_folder::System;
use crate::run::run;
use crate::supervised_record::{SeenRunning, files_given_to_jobs, is_given_to_a_job};
use crate::supervisor::supervises_a_job;
use crate::{
    ListedProcess, Processes, ProcessesUnread, Ps, START_READ_LATE_BY_AT_MOST, StartedProcess,
};

const PROC: &str = "/proc";
const PASSES_OVER_PROC_AT_MOST: usize = 100;
const LSOF: &str = "/usr/sbin/lsof";
const LSOF_TELLS_PIDS_AND_NAMES: [&str; 6] = ["-n", "-P", "-w", "-F", "pn", "--"];
const LSOF_ANSWERS_WITHIN: Duration = Duration::from_secs(5);
const READS_IN_A_LOOK_AT_MOST: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Holding {
    pid: u32,
    file: PathBuf,
}

pub(crate) trait Table {
    fn list(&self) -> Result<Vec<ListedProcess>, ProcessesUnread>;
    fn holdings(&self) -> Result<Vec<Holding>, String>;
    fn signal(&self, process: Pid, signal: Signal) -> rustix::io::Result<()>;
    fn signal_group(&self, group: Pid, signal: Signal) -> rustix::io::Result<()>;
}

#[derive(Debug)]
pub(crate) struct ThisMachine {
    processes: Ps,
    all_jobs: PathBuf,
}

impl ThisMachine {
    pub(crate) fn with_jobs_in(all_jobs: &Path) -> ThisMachine {
        ThisMachine {
            processes: Ps::default(),
            all_jobs: all_jobs.to_owned(),
        }
    }
}

impl Table for ThisMachine {
    fn list(&self) -> Result<Vec<ListedProcess>, ProcessesUnread> {
        self.processes.list()
    }

    fn holdings(&self) -> Result<Vec<Holding>, String> {
        match System::HERE {
            System::Linux => holdings_in_proc(),
            System::MacOs => holdings_told_by_lsof(Path::new(LSOF), &self.all_jobs),
        }
        .map_err(|error| format!("cannot read which processes hold a job's file: {error}"))
    }

    fn signal(&self, process: Pid, signal: Signal) -> rustix::io::Result<()> {
        kill_process(process, signal)
    }

    fn signal_group(&self, group: Pid, signal: Signal) -> rustix::io::Result<()> {
        kill_process_group(group, signal)
    }
}

fn holdings_in_proc() -> std::io::Result<Vec<Holding>> {
    let every_pid = || {
        let entries = std::fs::read_dir(PROC)?.flatten();
        Ok(entries
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .collect())
    };
    held_by_each(every_pid, |pid| {
        std::fs::read_dir(format!("{PROC}/{pid}/fd"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|fd| std::fs::read_link(fd.path()).ok())
            .filter(|file| is_given_to_a_job(file))
            .collect()
    })
}

fn held_by_each(
    every_pid: impl Fn() -> std::io::Result<Vec<u32>>,
    held_by: impl Fn(u32) -> Vec<PathBuf>,
) -> std::io::Result<Vec<Holding>> {
    let mut asked = BTreeSet::new();
    let mut holdings = Vec::new();
    for _ in 0..PASSES_OVER_PROC_AT_MOST {
        let mut pids = every_pid()?;
        pids.retain(|pid| asked.insert(*pid));
        if pids.is_empty() {
            return Ok(holdings);
        }
        for pid in pids {
            holdings.extend(held_by(pid).into_iter().map(|file| Holding { pid, file }));
        }
    }
    Err(Error::other(
        "new processes kept starting while they were read",
    ))
}

fn holdings_told_by_lsof(lsof: &Path, all_jobs: &Path) -> std::io::Result<Vec<Holding>> {
    let args: Vec<OsString> = LSOF_TELLS_PIDS_AND_NAMES
        .iter()
        .map(OsString::from)
        .chain(
            files_given_to_jobs(all_jobs)?
                .into_iter()
                .map(PathBuf::into_os_string),
        )
        .collect();
    let ran = run(lsof, &args, LSOF_ANSWERS_WITHIN).map_err(|error| Error::other(error.why()))?;
    if ran.stdout.is_empty() && !ran.stderr.trim().is_empty() {
        return Err(Error::other(ran.stderr.trim().to_owned()));
    }
    Ok(parse_lsof(&ran.stdout))
}

fn parse_lsof(told: &str) -> Vec<Holding> {
    let mut holdings = Vec::new();
    let mut of = None;
    for line in told.lines() {
        if let Some(pid) = line.strip_prefix('p') {
            of = pid.parse().ok();
        } else if let (Some(pid), Some(file)) = (of, line.strip_prefix('n')) {
            holdings.push(Holding {
                pid,
                file: PathBuf::from(file),
            });
        }
    }
    holdings
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Left {
    Nothing,
    Processes(Vec<u32>),
    Unread,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holders {
    NotAsked,
    AllListed,
    SomeEnded,
    Unread,
}

#[derive(Debug)]
struct Seen {
    running: Vec<ListedProcess>,
    holders: Holders,
}

impl Seen {
    fn may_miss_some(&self) -> bool {
        matches!(self.holders, Holders::SomeEnded | Holders::Unread)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    NotYet,
    Asked { kill_at: Option<Instant> },
}

#[derive(Debug)]
pub(crate) struct JobProcesses<T> {
    table: T,
    supervisor: u32,
    group: Option<Pid>,
    orphan: Option<SeenRunning>,
    file: PathBuf,
    remembered: Vec<StartedProcess>,
    ending: Ending,
    told: Vec<StartedProcess>,
    group_told: bool,
    all_others_told: bool,
    unread: Option<String>,
}

impl<T: Table> JobProcesses<T> {
    pub(crate) fn of(table: T, supervisor: u32, command: Pid, file: PathBuf) -> JobProcesses<T> {
        JobProcesses {
            table,
            supervisor,
            group: Some(command),
            orphan: None,
            file,
            remembered: Vec::new(),
            ending: Ending::NotYet,
            told: Vec::new(),
            group_told: false,
            all_others_told: false,
            unread: None,
        }
    }

    pub(crate) fn of_an_orphan(
        table: T,
        supervisor: u32,
        command: SeenRunning,
        file: PathBuf,
    ) -> JobProcesses<T> {
        JobProcesses {
            group: None,
            orphan: Some(command),
            ..JobProcesses::of(table, supervisor, Pid::INIT, file)
        }
    }

    pub(crate) fn end_and_kill_at(&mut self, kill_at: Option<Instant>) {
        if self.ending == Ending::NotYet {
            self.ending = Ending::Asked { kill_at };
        }
    }

    pub(crate) fn kill_at(&self) -> Option<Instant> {
        match self.ending {
            Ending::NotYet => None,
            Ending::Asked { kill_at } => kill_at,
        }
    }

    pub(crate) fn why_unread(&self) -> Option<&str> {
        self.unread.as_deref()
    }

    pub(crate) fn look(&mut self, now: Instant) -> Left {
        let signal = match self.ending {
            Ending::NotYet => None,
            Ending::Asked { kill_at } if kill_at.is_some_and(|at| at <= now) => Some(Signal::KILL),
            Ending::Asked { .. } => Some(Signal::TERM),
        };
        let kills = signal == Some(Signal::KILL);
        let asks_who_holds_the_file = kills || (signal.is_some() && !self.all_others_told);
        let mut seen = self.seen(asks_who_holds_the_file);
        if signal.is_some()
            && !asks_who_holds_the_file
            && seen.as_ref().is_ok_and(|seen| seen.running.is_empty())
        {
            seen = self.seen(true);
        }
        if let Some(signal) = signal {
            self.tell(signal, seen.as_ref().ok());
        }
        match seen {
            Ok(seen) if !seen.running.is_empty() => {
                let pids = seen.running.iter().map(|listed| listed.process.pid);
                Left::Processes(pids.collect())
            }
            Ok(seen) if seen.may_miss_some() => Left::Unread,
            Ok(_) => Left::Nothing,
            Err(error) => {
                self.unread = Some(error.to_string());
                Left::Unread
            }
        }
    }

    pub(crate) fn kill_group(&self) {
        if let Some(group) = self.group {
            let _ = self.table.signal_group(group, Signal::KILL);
        }
    }

    fn tell(&mut self, signal: Signal, seen: Option<&Seen>) {
        let kills = signal == Signal::KILL;
        let any = seen.is_none_or(|seen| !seen.running.is_empty());
        let group = self.group.filter(|_| any && (kills || !self.group_told));
        let tells_the_group = group.is_some();
        if let Some(group) = group {
            let _ = self.table.signal_group(group, signal);
            self.group_told = true;
        }
        let Some(seen) = seen else {
            return;
        };
        for listed in &seen.running {
            let tells_it = if self.is_in_group(listed) {
                tells_the_group
            } else {
                let tells_it =
                    kills || !(self.all_others_told || is_among(&self.told, listed.process));
                if let Some(pid) = Pid::from_raw(listed.process.pid.cast_signed())
                    && tells_it
                {
                    let _ = self.table.signal(pid, signal);
                }
                tells_it
            };
            if tells_it {
                self.told.push(listed.process);
            }
        }
        self.all_others_told |= !seen.may_miss_some();
    }

    fn seen(&mut self, asks_who_holds_the_file: bool) -> Result<Seen, ProcessesUnread> {
        for _ in 1..READS_IN_A_LOOK_AT_MOST {
            let seen = self.read(asks_who_holds_the_file)?;
            if seen.holders != Holders::SomeEnded {
                return Ok(seen);
            }
        }
        let seen = self.read(asks_who_holds_the_file)?;
        if seen.holders == Holders::SomeEnded {
            self.unread = Some(String::from(
                "processes that held the job's file kept ending before they were listed",
            ));
        }
        Ok(seen)
    }

    fn read(&mut self, asks_who_holds_the_file: bool) -> Result<Seen, ProcessesUnread> {
        if self.orphan.is_some() {
            self.group = None;
        }
        let holders = asks_who_holds_the_file.then(|| self.table.holdings());
        let listed: BTreeMap<u32, ListedProcess> = self
            .table
            .list()?
            .into_iter()
            .map(|listed| (listed.process.pid, listed))
            .collect();
        if let Some(command) = self.orphan
            && listed.get(&command.pid).is_some_and(|now| command.is(now))
        {
            self.group = Pid::from_raw(command.pid.cast_signed());
        }
        let has_ended = |pid: &u32| listed.get(pid).is_none_or(|listed| listed.ended);
        let (pids, holders) = match holders {
            None => (Vec::new(), Holders::NotAsked),
            Some(Err(why)) => {
                self.unread = Some(why);
                (Vec::new(), Holders::Unread)
            }
            Some(Ok(holdings)) => {
                let pids = self.holders_among(&holdings);
                let holders = if pids.iter().any(has_ended) {
                    Holders::SomeEnded
                } else {
                    Holders::AllListed
                };
                (pids, holders)
            }
        };
        let running: Vec<ListedProcess> = listed
            .values()
            .filter(|process| !process.ended && self.is_of_the_job(process, &listed, &pids))
            .cloned()
            .collect();
        self.remembered = running.iter().map(|listed| listed.process).collect();
        Ok(Seen { running, holders })
    }

    fn holders_among(&self, holdings: &[Holding]) -> Vec<u32> {
        let holds = |pid: u32, file: &Path| {
            holdings
                .iter()
                .any(|held| held.pid == pid && held.file == file)
        };
        let is_of_a_job_started_inside = |file: &Path| {
            file != self.file && !holds(self.supervisor, file) && !was_made_before(file, &self.file)
        };
        holdings
            .iter()
            .filter(|held| held.file == self.file)
            .map(|held| held.pid)
            .filter(|pid| {
                !holdings
                    .iter()
                    .any(|held| held.pid == *pid && is_of_a_job_started_inside(&held.file))
            })
            .collect()
    }

    fn is_of_the_job(
        &self,
        process: &ListedProcess,
        listed: &BTreeMap<u32, ListedProcess>,
        holders: &[u32],
    ) -> bool {
        let mut known = false;
        let mut above = Some(process);
        for _ in 0..listed.len() {
            let Some(at) = above.filter(|at| at.process.pid != self.supervisor) else {
                break;
            };
            if supervises_a_job(&at.command) {
                return false;
            }
            known |= self.is_in_group(at)
                || holders.contains(&at.process.pid)
                || is_among(&self.remembered, at.process);
            above = listed.get(&at.parent);
        }
        known
    }

    fn is_in_group(&self, listed: &ListedProcess) -> bool {
        self.group
            .is_some_and(|group| listed.group == Some(group.as_raw_pid().cast_unsigned()))
    }
}

fn was_made_before(file: &Path, other: &Path) -> bool {
    let made = |file: &Path| file.metadata().and_then(|file| file.modified());
    matches!((made(file), made(other)), (Ok(file), Ok(other)) if file < other)
}

fn is_among(seen: &[StartedProcess], process: StartedProcess) -> bool {
    seen.iter().any(|seen| {
        let apart = process.started_at.duration_since(seen.started_at).abs();
        seen.pid == process.pid && apart <= START_READ_LATE_BY_AT_MOST
    })
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use jiff::Timestamp;
    use rustix::io::Errno;
    use rustix::process::{Pid, Signal};

    use super::{
        Holding, JobProcesses, Left, READS_IN_A_LOOK_AT_MOST, Table, held_by_each,
        holdings_told_by_lsof, parse_lsof,
    };
    use crate::run::call_began;
    use crate::supervised_record::SeenRunning;
    use crate::{ListedProcess, ProcessesUnread, StartedProcess};

    const SUPERVISOR: u32 = 50;
    const COMMAND: u32 = 60;
    const INIT: u32 = 1;
    const OWN_FILE: &str = "/r/supervised-jobs/wf-1/given-to-the-job";
    const INNER_FILE: &str = "/r/supervised-jobs/wf-2/given-to-the-job";
    const OUTER_FILE: &str = "/r/supervised-jobs/wf-0/given-to-the-job";
    const STOP_TIMEOUT: Duration = Duration::from_secs(10);

    #[derive(Debug, Default)]
    struct World {
        listed: Vec<ListedProcess>,
        holdings: Vec<Holding>,
        signals: Vec<(&'static str, u32, Signal)>,
        unread: bool,
        holders_unread: bool,
        once_holders_are_read: VecDeque<(Vec<ListedProcess>, Vec<Holding>)>,
    }

    #[derive(Debug, Clone, Default)]
    struct Fake(Rc<RefCell<World>>);

    impl Table for Fake {
        fn list(&self) -> Result<Vec<ListedProcess>, ProcessesUnread> {
            let world = self.0.borrow();
            if world.unread {
                let why = String::from("made up");
                return Err(ProcessesUnread { why });
            }
            Ok(world.listed.clone())
        }

        fn holdings(&self) -> Result<Vec<Holding>, String> {
            let mut world = self.0.borrow_mut();
            if world.holders_unread {
                return Err(String::from("made up"));
            }
            let read = world.holdings.clone();
            if let Some((listed, holdings)) = world.once_holders_are_read.pop_front() {
                world.listed = listed;
                world.holdings = holdings;
            }
            Ok(read)
        }

        fn signal(&self, process: Pid, signal: Signal) -> rustix::io::Result<()> {
            let pid = process.as_raw_pid().cast_unsigned();
            let mut world = self.0.borrow_mut();
            world.signals.push(("process", pid, signal));
            Ok(())
        }

        fn signal_group(&self, group: Pid, signal: Signal) -> rustix::io::Result<()> {
            let id = group.as_raw_pid().cast_unsigned();
            let mut world = self.0.borrow_mut();
            world.signals.push(("group", id, signal));
            let mut members = world.listed.iter().filter(|seen| seen.group == Some(id));
            if members.all(|seen| seen.ended) {
                return Err(Errno::PERM);
            }
            Ok(())
        }
    }

    impl Fake {
        fn lists(&self, listed: impl IntoIterator<Item = ListedProcess>) {
            self.0.borrow_mut().listed = listed.into_iter().collect();
        }

        fn holds(&self, pid: u32, files: &[&str]) {
            let held = files.iter().map(|file| holding(pid, file));
            self.0.borrow_mut().holdings.extend(held);
        }

        fn is_replaced_once_holders_are_read(
            &self,
            listed: impl IntoIterator<Item = ListedProcess>,
            holder: u32,
        ) {
            let then = (
                listed.into_iter().collect(),
                vec![holding(holder, OWN_FILE)],
            );
            self.0.borrow_mut().once_holders_are_read.push_back(then);
        }

        fn signals(&self) -> Vec<(&'static str, u32, Signal)> {
            std::mem::take(&mut self.0.borrow_mut().signals)
        }

        fn job(&self) -> JobProcesses<Fake> {
            let command = Pid::from_raw(COMMAND.cast_signed()).unwrap();
            JobProcesses::of(self.clone(), SUPERVISOR, command, PathBuf::from(OWN_FILE))
        }
    }

    fn orphan(fake: &Fake, file: &Path) -> JobProcesses<Fake> {
        let command = SeenRunning {
            pid: COMMAND,
            at: command().process.started_at,
            started: None,
        };
        JobProcesses::of_an_orphan(fake.clone(), SUPERVISOR, command, file.to_owned())
    }

    fn holding(pid: u32, file: &str) -> Holding {
        Holding {
            pid,
            file: PathBuf::from(file),
        }
    }

    fn process(pid: u32, parent: u32, group: u32) -> ListedProcess {
        let started_at: Timestamp = "2026-12-25T10:00:00Z".parse().unwrap();
        ListedProcess {
            process: StartedProcess { pid, started_at },
            parent,
            group: Some(group),
            ended: false,
            memory_bytes: 0,
            command: format!("made-up {pid}"),
        }
    }

    fn command() -> ListedProcess {
        process(COMMAND, SUPERVISOR, COMMAND)
    }

    fn unreaped(listed: ListedProcess) -> ListedProcess {
        ListedProcess {
            ended: true,
            ..listed
        }
    }

    fn supervising(listed: ListedProcess) -> ListedProcess {
        ListedProcess {
            command: String::from("/a b/wf supervise-job --detached /r r/supervised-jobs/wf-2"),
            ..listed
        }
    }

    fn times() -> (Instant, Instant) {
        let now = call_began();
        (now, now + STOP_TIMEOUT)
    }

    #[test]
    fn what_was_seen_under_the_job_is_ended_after_it_lost_its_parent_and_its_group() {
        let fake = Fake::default();
        let mut job = fake.job();
        let (now, kill_at) = times();
        fake.lists([command(), process(70, COMMAND, 70), process(99, INIT, 99)]);
        assert_eq!(job.look(now), Left::Processes(vec![COMMAND, 70]));
        assert_eq!(fake.signals(), []);

        let left = [
            unreaped(command()),
            process(70, INIT, 70),
            process(71, 70, 71),
        ];
        fake.lists(left.into_iter().chain([process(99, INIT, 99)]));
        job.end_and_kill_at(Some(kill_at));
        assert_eq!(job.look(now), Left::Processes(vec![70, 71]));
        let to_each = |signal| {
            vec![
                ("group", COMMAND, signal),
                ("process", 70, signal),
                ("process", 71, signal),
            ]
        };
        assert_eq!(fake.signals(), to_each(Signal::TERM));
        job.look(now);
        assert_eq!(fake.signals(), [], "a stop asks once");
        job.look(kill_at);
        assert_eq!(fake.signals(), to_each(Signal::KILL));
    }

    #[test]
    fn what_no_look_saw_is_found_by_the_file_it_holds() {
        let fake = Fake::default();
        let mut job = fake.job();
        let (now, kill_at) = times();
        fake.lists([
            unreaped(command()),
            process(70, INIT, 70),
            process(99, INIT, 99),
        ]);
        fake.holds(SUPERVISOR, &[OUTER_FILE]);
        fake.holds(70, &[OUTER_FILE, OWN_FILE]);
        fake.holds(99, &[OUTER_FILE]);
        job.end_and_kill_at(Some(kill_at));
        assert_eq!(job.look(now), Left::Processes(vec![70]));
    }

    #[test]
    fn a_pid_that_another_program_has_taken_since_is_not_signalled() {
        let fake = Fake::default();
        let mut job = fake.job();
        let (now, kill_at) = times();
        fake.lists([command(), process(70, COMMAND, 70)]);
        job.look(now);
        let mut later = process(70, INIT, 70);
        later.process.started_at += Duration::from_mins(1);
        fake.lists([unreaped(command()), later, process(71, 70, 71)]);
        job.end_and_kill_at(Some(kill_at));
        assert_eq!(job.look(now), Left::Nothing);
        assert_eq!(job.look(kill_at), Left::Nothing);
        assert_eq!(fake.signals(), []);
    }

    #[test]
    fn a_job_started_from_inside_is_not_part_of_the_job_even_if_its_supervisor_was_seen_before() {
        let fake = Fake::default();
        let mut job = fake.job();
        let (now, kill_at) = times();
        fake.lists([
            command(),
            process(70, COMMAND, COMMAND),
            process(80, 70, COMMAND),
        ]);
        job.look(now);
        fake.lists([
            command(),
            process(70, COMMAND, COMMAND),
            supervising(process(80, INIT, 79)),
            process(81, 80, 81),
            process(82, INIT, 82),
        ]);
        fake.holds(80, &[OWN_FILE]);
        fake.holds(81, &[OWN_FILE, INNER_FILE]);
        fake.holds(82, &[OWN_FILE, INNER_FILE]);
        job.end_and_kill_at(Some(kill_at));
        assert_eq!(job.look(now), Left::Processes(vec![COMMAND, 70]));
        assert_eq!(fake.signals(), [("group", COMMAND, Signal::TERM)]);
    }

    #[test]
    fn a_group_of_unreaped_processes_is_empty_though_it_answers_not_permitted() {
        let fake = Fake::default();
        let mut job = fake.job();
        let (now, kill_at) = times();
        fake.lists([unreaped(command()), unreaped(process(70, INIT, COMMAND))]);
        let group = Pid::from_raw(COMMAND.cast_signed()).unwrap();
        assert_eq!(fake.signal_group(group, Signal::TERM), Err(Errno::PERM));
        job.end_and_kill_at(Some(kill_at));
        assert_eq!(job.look(now), Left::Nothing);
    }

    #[test]
    fn processes_that_cannot_be_listed_are_never_said_to_be_gone_and_the_group_is_told() {
        let fake = Fake::default();
        let mut job = fake.job();
        let (now, kill_at) = times();
        fake.lists([command(), process(70, COMMAND, 70)]);
        job.look(now);
        fake.0.borrow_mut().unread = true;
        job.end_and_kill_at(Some(kill_at));
        assert_eq!(job.look(now), Left::Unread);
        assert!(job.why_unread().unwrap().contains("made up"));
        assert_eq!(fake.signals(), [("group", COMMAND, Signal::TERM)]);
        fake.0.borrow_mut().unread = false;
        assert_eq!(job.look(now), Left::Processes(vec![COMMAND, 70]));
        assert_eq!(fake.signals(), [("process", 70, Signal::TERM)]);
    }

    #[test]
    fn the_orphan_of_a_holder_that_ended_before_it_was_listed_is_found_and_told() {
        let (now, kill_at) = times();
        let ended_holders = [
            vec![unreaped(command())],
            vec![unreaped(command()), unreaped(process(70, INIT, 70))],
        ];
        for others in ended_holders {
            let fake = Fake::default();
            let mut job = fake.job();
            fake.lists([unreaped(command()), process(70, INIT, 70)]);
            fake.holds(70, &[OWN_FILE]);
            let orphan = process(71, INIT, 70);
            fake.is_replaced_once_holders_are_read(others.into_iter().chain([orphan]), 71);
            job.end_and_kill_at(Some(kill_at));
            assert_eq!(job.look(now), Left::Processes(vec![71]));
            assert!(fake.signals().contains(&("process", 71, Signal::TERM)));
            assert_eq!(job.why_unread(), None);
        }
    }

    #[test]
    fn holders_that_keep_ending_before_they_are_listed_are_never_said_to_be_gone() {
        let fake = Fake::default();
        let mut job = fake.job();
        let (now, kill_at) = times();
        let reads = u32::try_from(READS_IN_A_LOOK_AT_MOST).unwrap();
        fake.lists([process(70, INIT, 70)]);
        fake.holds(70, &[OWN_FILE]);
        for pid in 71..=70 + reads {
            fake.is_replaced_once_holders_are_read([process(pid, INIT, 70)], pid);
        }
        job.end_and_kill_at(Some(kill_at));
        assert_eq!(job.look(now), Left::Unread);
        assert!(job.why_unread().unwrap().contains("kept ending"));
        assert_eq!(fake.signals(), []);
        assert_eq!(job.look(now), Left::Processes(vec![70 + reads]));
        assert!(
            fake.signals()
                .contains(&("process", 70 + reads, Signal::TERM))
        );
    }

    #[test]
    fn a_holder_that_is_listed_and_left_out_on_purpose_does_not_keep_the_job_open() {
        let fake = Fake::default();
        let mut job = fake.job();
        let (now, kill_at) = times();
        fake.lists([
            unreaped(command()),
            supervising(process(80, INIT, 79)),
            process(81, 80, 81),
        ]);
        fake.holds(80, &[OWN_FILE]);
        fake.holds(81, &[OWN_FILE]);
        job.end_and_kill_at(Some(kill_at));
        assert_eq!(job.look(now), Left::Nothing);
        assert_eq!(fake.signals(), []);
    }

    #[test]
    fn while_the_holders_cannot_be_read_nothing_is_said_to_be_gone_and_each_is_told_once() {
        let fake = Fake::default();
        let mut job = fake.job();
        let (now, kill_at) = times();
        fake.lists([command(), process(70, COMMAND, 70), process(71, INIT, 71)]);
        fake.holds(71, &[OWN_FILE]);
        fake.0.borrow_mut().holders_unread = true;
        job.end_and_kill_at(Some(kill_at));
        assert_eq!(job.look(now), Left::Processes(vec![COMMAND, 70]));
        assert_eq!(
            fake.signals(),
            [
                ("group", COMMAND, Signal::TERM),
                ("process", 70, Signal::TERM)
            ]
        );
        fake.lists([unreaped(command()), process(71, INIT, 71)]);
        assert_eq!(job.look(now), Left::Unread);
        assert!(job.why_unread().unwrap().contains("made up"));
        assert_eq!(fake.signals(), []);

        fake.0.borrow_mut().holders_unread = false;
        fake.lists([
            unreaped(command()),
            process(70, INIT, 70),
            process(71, INIT, 71),
        ]);
        fake.holds(70, &[OWN_FILE]);
        assert_eq!(job.look(now), Left::Processes(vec![70, 71]));
        assert_eq!(fake.signals(), [("process", 71, Signal::TERM)]);

        let cleans_up = process(72, 71, 72);
        fake.lists([process(71, INIT, 71), cleans_up]);
        assert_eq!(job.look(now), Left::Processes(vec![71, 72]));
        assert_eq!(fake.signals(), [], "what starts after the stop is not told");
        job.look(kill_at);
        assert_eq!(
            fake.signals(),
            [
                ("group", COMMAND, Signal::KILL),
                ("process", 71, Signal::KILL),
                ("process", 72, Signal::KILL)
            ]
        );
    }

    #[test]
    fn a_holder_that_ends_while_the_holders_are_read_leaves_a_child_that_is_read_too() {
        let has_forked = Cell::new(false);
        let every_pid = || Ok(vec![if has_forked.get() { 71 } else { 70 }]);
        let held_by = |pid| {
            has_forked.set(true);
            let files = (pid == 71).then(|| PathBuf::from(OWN_FILE));
            files.into_iter().collect()
        };
        let read = held_by_each(every_pid, held_by).unwrap();
        assert_eq!(read, [holding(71, OWN_FILE)]);

        let last = Cell::new(0);
        let always_a_new_one = || Ok(vec![last.replace(last.get() + 1)]);
        assert!(held_by_each(always_a_new_one, |_| Vec::new()).is_err());
    }

    #[test]
    fn what_lsof_tells_names_each_holder_with_its_files() {
        let told = format!("p70\nf90\nn{OWN_FILE}\nf91\nn{INNER_FILE}\np71\nf90\nn{OWN_FILE}\n");
        assert_eq!(
            parse_lsof(&told),
            [
                holding(70, OWN_FILE),
                holding(70, INNER_FILE),
                holding(71, OWN_FILE)
            ]
        );
    }

    #[test]
    fn an_lsof_that_finds_no_holder_is_told_from_one_that_fails() {
        let dir = tempfile::tempdir().unwrap();
        let answered = |script: &str| {
            let lsof = dir.path().join("lsof");
            crate::write_program(&lsof, format!("#!/bin/sh\n{script}\n")).unwrap();
            holdings_told_by_lsof(&lsof, Path::new("/nonexistent"))
        };
        assert_eq!(answered("exit 1").unwrap(), []);
        let error = answered("echo 'made up' >&2; exit 1").unwrap_err();
        assert_eq!(error.to_string(), "made up");
    }

    #[test]
    fn the_group_of_an_orphan_is_told_while_its_command_runs_and_never_once_another_has_its_pid() {
        let (now, kill_at) = times();
        let fake = Fake::default();
        let mut job = orphan(&fake, Path::new(OWN_FILE));
        job.end_and_kill_at(Some(kill_at));
        fake.lists([command(), process(70, COMMAND, COMMAND)]);
        assert_eq!(job.look(now), Left::Processes(vec![COMMAND, 70]));
        assert_eq!(fake.signals(), [("group", COMMAND, Signal::TERM)]);

        let mut stranger = command();
        stranger.process.started_at += Duration::from_mins(1);
        let its_child = process(71, COMMAND, COMMAND);
        fake.lists([stranger.clone(), its_child.clone(), process(70, INIT, 70)]);
        assert_eq!(job.look(kill_at), Left::Processes(vec![70]));
        assert_eq!(fake.signals(), [("process", 70, Signal::KILL)]);
        job.kill_group();
        fake.0.borrow_mut().unread = true;
        assert_eq!(job.look(kill_at), Left::Unread);
        assert_eq!(fake.signals(), []);

        let fake = Fake::default();
        let mut job = orphan(&fake, Path::new(OWN_FILE));
        job.end_and_kill_at(Some(kill_at));
        fake.lists([stranger, its_child]);
        assert_eq!(job.look(kill_at), Left::Nothing);
        assert_eq!(fake.signals(), []);
    }

    #[test]
    fn what_an_orphan_inside_a_job_left_is_its_own_though_it_holds_the_file_of_the_job_around() {
        let dir = tempfile::tempdir().unwrap();
        let [around, own, inside] = ["around", "own", "inside"].map(|name| dir.path().join(name));
        let hour = Duration::from_hours(1);
        for (file, age) in [(&around, hour * 2), (&own, hour), (&inside, Duration::ZERO)] {
            let file = std::fs::File::create(file).unwrap();
            let made = file.metadata().unwrap().modified().unwrap();
            file.set_modified(made - age).unwrap();
        }
        let fake = Fake::default();
        let [around, own_file, inside] =
            [&around, &own, &inside].map(|file| file.to_str().unwrap());
        fake.lists([process(70, INIT, 70), process(71, INIT, 71)]);
        fake.holds(70, &[around, own_file]);
        fake.holds(71, &[around, own_file, inside]);
        let mut job = orphan(&fake, &own);
        let (now, kill_at) = times();
        job.end_and_kill_at(Some(kill_at));
        assert_eq!(job.look(now), Left::Processes(vec![70]));
    }
}
