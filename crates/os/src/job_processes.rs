use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Error;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process, kill_process_group};

use crate::machine_folder::System;
use crate::run::run;
use crate::supervised_record::{files_given_to_jobs, is_given_to_a_job};
use crate::supervisor::supervises_a_job;
use crate::{
    ListedProcess, Processes, ProcessesUnread, Ps, START_READ_LATE_BY_AT_MOST, StartedProcess,
};

const PROC: &str = "/proc";
const LSOF: &str = "/usr/sbin/lsof";
const LSOF_TELLS_PIDS_AND_NAMES: [&str; 6] = ["-n", "-P", "-w", "-F", "pn", "--"];
const LSOF_ANSWERS_WITHIN: Duration = Duration::from_secs(5);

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
    let pids = std::fs::read_dir(PROC)?
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok());
    Ok(pids
        .flat_map(|pid: u32| {
            std::fs::read_dir(format!("{PROC}/{pid}/fd"))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|fd| std::fs::read_link(fd.path()).ok())
                .filter(|file| is_given_to_a_job(file))
                .map(move |file| Holding { pid, file })
        })
        .collect())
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
enum Ending {
    NotYet,
    Asked { kill_at: Option<Instant> },
}

#[derive(Debug)]
pub(crate) struct JobProcesses<T> {
    table: T,
    supervisor: u32,
    command: Pid,
    file: PathBuf,
    remembered: Vec<StartedProcess>,
    ending: Ending,
    group_told: bool,
    others_told: bool,
    unread: Option<String>,
}

impl<T: Table> JobProcesses<T> {
    pub(crate) fn of(table: T, supervisor: u32, command: Pid, file: PathBuf) -> JobProcesses<T> {
        JobProcesses {
            table,
            supervisor,
            command,
            file,
            remembered: Vec::new(),
            ending: Ending::NotYet,
            group_told: false,
            others_told: false,
            unread: None,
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
        let asks_who_holds_the_file = kills || (signal.is_some() && !self.others_told);
        let mut seen = self.running(asks_who_holds_the_file);
        if signal.is_some() && !asks_who_holds_the_file && seen.as_ref().is_ok_and(Vec::is_empty) {
            seen = self.running(true);
        }
        if let Some(signal) = signal {
            self.tell(signal, seen.as_deref().ok());
        }
        match seen {
            Ok(running) if running.is_empty() => Left::Nothing,
            Ok(running) => {
                Left::Processes(running.iter().map(|listed| listed.process.pid).collect())
            }
            Err(error) => {
                self.unread = Some(error.to_string());
                Left::Unread
            }
        }
    }

    pub(crate) fn kill_group(&self) {
        let _ = self.table.signal_group(self.command, Signal::KILL);
    }

    fn tell(&mut self, signal: Signal, running: Option<&[ListedProcess]>) {
        let kills = signal == Signal::KILL;
        let any = running.is_none_or(|running| !running.is_empty());
        if any && (kills || !self.group_told) {
            let _ = self.table.signal_group(self.command, signal);
            self.group_told = true;
        }
        let Some(running) = running else {
            return;
        };
        if kills || !self.others_told {
            for listed in running.iter().filter(|listed| !self.is_in_group(listed)) {
                if let Some(pid) = Pid::from_raw(listed.process.pid.cast_signed()) {
                    let _ = self.table.signal(pid, signal);
                }
            }
            self.others_told = true;
        }
    }

    fn running(
        &mut self,
        asks_who_holds_the_file: bool,
    ) -> Result<Vec<ListedProcess>, ProcessesUnread> {
        let holders = if asks_who_holds_the_file {
            self.holders()
        } else {
            Vec::new()
        };
        let listed: BTreeMap<u32, ListedProcess> = self
            .table
            .list()?
            .into_iter()
            .map(|listed| (listed.process.pid, listed))
            .collect();
        let running: Vec<ListedProcess> = listed
            .values()
            .filter(|process| !process.ended && self.is_of_the_job(process, &listed, &holders))
            .cloned()
            .collect();
        self.remembered = running.iter().map(|listed| listed.process).collect();
        Ok(running)
    }

    fn holders(&mut self) -> Vec<u32> {
        let holdings = match self.table.holdings() {
            Ok(holdings) => holdings,
            Err(why) => {
                self.unread = Some(why);
                return Vec::new();
            }
        };
        let holds = |pid: u32, file: &Path| {
            holdings
                .iter()
                .any(|held| held.pid == pid && held.file == file)
        };
        let is_of_a_job_started_inside =
            |file: &Path| file != self.file && !holds(self.supervisor, file);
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
                || self.remembers(at.process);
            above = listed.get(&at.parent);
        }
        known
    }

    fn is_in_group(&self, listed: &ListedProcess) -> bool {
        listed.group == Some(self.command.as_raw_pid().cast_unsigned())
    }

    fn remembers(&self, process: StartedProcess) -> bool {
        self.remembered.iter().any(|seen| {
            let apart = process.started_at.duration_since(seen.started_at).abs();
            seen.pid == process.pid && apart <= START_READ_LATE_BY_AT_MOST
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use jiff::Timestamp;
    use rustix::io::Errno;
    use rustix::process::{Pid, Signal};

    use super::{Holding, JobProcesses, Left, Table, holdings_told_by_lsof, parse_lsof};
    use crate::run::call_began;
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
            Ok(self.0.borrow().holdings.clone())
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
            let held = files.iter().map(|file| Holding {
                pid,
                file: PathBuf::from(file),
            });
            self.0.borrow_mut().holdings.extend(held);
        }

        fn signals(&self) -> Vec<(&'static str, u32, Signal)> {
            std::mem::take(&mut self.0.borrow_mut().signals)
        }

        fn job(&self) -> JobProcesses<Fake> {
            let command = Pid::from_raw(COMMAND.cast_signed()).unwrap();
            JobProcesses::of(self.clone(), SUPERVISOR, command, PathBuf::from(OWN_FILE))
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
    fn what_lsof_tells_names_each_holder_with_its_files() {
        let told = format!("p70\nf90\nn{OWN_FILE}\nf91\nn{INNER_FILE}\np71\nf90\nn{OWN_FILE}\n");
        let holding = |pid, file: &str| Holding {
            pid,
            file: PathBuf::from(file),
        };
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
}
