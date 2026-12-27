use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Result, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::supervised_job::{Event, State};
use serde::{Deserialize, Serialize};

use crate::asleep::Asleep;
use crate::awake::log_job_does_not_keep_awake;
use crate::job_memory::{JobMemory, MemoryRead};
use crate::machine_folder::create_for_owner_alone;
use crate::run::call_ended;
use crate::{
    End, JobName, ListedProcess, Process, Processes, ProcessesUnread, Ps, StartedProcess,
    remove_tree,
};

const FOLDER: &str = "supervised-jobs";
const LOCK: &str = "lock";
const RECORD: &str = "record.json";
const LOG: &str = "supervisor.log";
const MAY_SLEEP: &str = "why-the-machine-may-sleep";
const STOP_ASKED: &str = "stop";
const BEING_WRITTEN: &str = ".new-";
const BEING_REMOVED: &str = ".gone-";
const INSIDE: &str = "job";
const GIVEN_TO_THE_JOB: &str = "given-to-the-job";
pub(crate) const TEMPORARY: &str = "tmp";
const KEPT_AFTER_THE_END: SignedDuration = SignedDuration::from_hours(7 * 24);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Started {
    AtTick(i64),
    AsListed(Timestamp),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SeenRunning {
    pub(crate) pid: u32,
    pub(crate) at: Timestamp,
    pub(crate) started: Option<Started>,
}

impl SeenRunning {
    pub(crate) fn now(pid: u32) -> SeenRunning {
        SeenRunning::told_by(pid, Process::running(pid), &Ps::default())
    }

    fn told_by(pid: u32, process: Option<Process>, processes: &dyn Processes) -> SeenRunning {
        let at = call_ended();
        let as_listed = || {
            let listed = processes.process(pid).ok()??;
            Some(Started::AsListed(listed.process.started_at))
        };
        SeenRunning {
            pid,
            at,
            started: process
                .map(|process| Started::AtTick(process.started))
                .or_else(as_listed),
        }
    }

    pub(crate) fn this_process() -> SeenRunning {
        SeenRunning::now(std::process::id())
    }

    pub(crate) fn still_runs(
        &self,
        processes: &dyn Processes,
    ) -> std::result::Result<bool, ProcessesUnread> {
        let listed = processes.process(self.pid)?;
        Ok(listed.is_some_and(|listed| self.is(&listed)))
    }

    pub(crate) fn is(&self, listed: &ListedProcess) -> bool {
        let pid = self.pid;
        listed.process.pid == pid
            && !listed.ended
            && match self.started {
                Some(Started::AtTick(started)) => Process { pid, started }.still_runs(),
                Some(Started::AsListed(started_at)) => listed
                    .process
                    .is_the_one(StartedProcess { pid, started_at }),
                None => listed.has_run_since(self.at),
            }
    }

    fn left_in_its_group(&self, ended_at: Option<Timestamp>, listed: &[ListedProcess]) -> bool {
        let mut running = listed
            .iter()
            .filter(|listed| listed.group == Some(self.pid) && !listed.ended);
        let led_by_another = running
            .clone()
            .any(|member| member.process.pid == self.pid && !self.is(member));
        !led_by_another
            && running.any(|member| ended_at.is_none_or(|ended_at| member.has_run_since(ended_at)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileOfAJobAround {
    path: PathBuf,
    inode: u64,
}

impl FileOfAJobAround {
    pub(crate) fn at(path: PathBuf) -> Result<Option<FileOfAJobAround>> {
        match path.metadata() {
            Ok(file) => Ok(Some(FileOfAJobAround {
                inode: file.ino(),
                path,
            })),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn is(&self, file: &Path) -> bool {
        self.path == file && file.metadata().is_ok_and(|now| now.ino() == self.inode)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    #[serde(with = "in_a_word")]
    pub(crate) state: State,
    pub(crate) boot: String,
    pub(crate) kept_by: SeenRunning,
    pub(crate) command: Option<SeenRunning>,
    pub(crate) around: Vec<FileOfAJobAround>,
    pub(crate) stop_timeout: Duration,
    pub(crate) promise: BTreeMap<String, String>,
    pub(crate) memory: Option<MemoryRead>,
    pub(crate) asleep: Option<Asleep>,
    pub(crate) end: Option<End>,
    pub(crate) lost_at: Option<Timestamp>,
}

impl Record {
    pub(crate) fn of_a_starting_job(
        stop_timeout: Duration,
        boot: String,
        promise: BTreeMap<String, String>,
    ) -> Record {
        Record {
            state: State::INITIAL,
            boot,
            kept_by: SeenRunning::this_process(),
            command: None,
            around: Vec::new(),
            stop_timeout,
            promise,
            memory: None,
            asleep: None,
            end: None,
            lost_at: None,
        }
    }

    pub(crate) fn is_over(&self) -> bool {
        matches!(self.state, State::Ended | State::Lost)
    }

    fn over_since(&self) -> Option<Timestamp> {
        match self.state {
            State::Ended => self.end.as_ref()?.ended_at,
            State::Lost => self.lost_at,
            _ => None,
        }
    }

    fn why_clear_it(&self, boot: &str, now: Timestamp) -> Option<Event> {
        if self.boot != boot {
            return Some(Event::Restart);
        }
        self.over_since()
            .is_some_and(|over| now.duration_since(over) >= KEPT_AFTER_THE_END)
            .then_some(Event::Forget)
    }

    pub(crate) fn has_processes_in(&self, listed: &[ListedProcess]) -> bool {
        self.is_kept_by_one_of(listed)
            || self
                .command
                .is_some_and(|command| command.left_in_its_group(self.over_since(), listed))
    }

    pub(crate) fn is_kept_by_one_of(&self, listed: &[ListedProcess]) -> bool {
        !self.is_over() && listed.iter().any(|one| self.kept_by.is(one))
    }
}

mod in_a_word {
    use machines::supervised_job::State;
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(state: &State, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(state)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<State, D::Error> {
        let word = String::deserialize(from)?;
        word.parse()
            .map_err(|_| D::Error::custom(format!("{word:?} is no state of a supervised job")))
    }
}

pub(crate) fn folder_beside(admission_lock: &Path) -> PathBuf {
    admission_lock.with_file_name(FOLDER)
}

pub(crate) fn lock_of(all: &Path) -> PathBuf {
    all.with_extension(LOCK)
}

pub(crate) fn names_in(all: &Path) -> Result<Vec<JobName>> {
    let entries = match std::fs::read_dir(all) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries
            .map_err(|error| Error::other(format!("cannot list {}: {error}", all.display())))?,
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        names.extend(name.to_str().and_then(|name| JobName::new(name).ok()));
    }
    names.sort();
    Ok(names)
}

pub(crate) fn alone_with_the_records(all: &Path) -> Result<File> {
    create_for_owner_alone(all)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_of(all))?;
    lock.lock()?;
    Ok(lock)
}

pub(crate) fn clear_what_is_over(
    all: &Path,
    _alone: &File,
    boot: &str,
    now: Timestamp,
) -> Result<()> {
    for name in names_in(all)? {
        let folder = JobFolder::of(all, &name);
        let Ok(Some(mut record)) = folder.read() else {
            continue;
        };
        if let Some(event) = record.why_clear_it(boot, now) {
            let _ = folder.step(&mut record, event, |_| {});
        }
    }
    Ok(())
}

pub(crate) fn is_folder_of_a_job(path: &Path) -> bool {
    path.is_absolute()
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|all| all == FOLDER)
}

pub(crate) fn is_given_to_a_job(file: &Path) -> bool {
    file.file_name()
        .is_some_and(|name| name == GIVEN_TO_THE_JOB)
        && file.parent().is_some_and(is_folder_of_a_job)
}

pub(crate) fn files_given_to_jobs(all: &Path) -> Result<Vec<PathBuf>> {
    let names = names_in(all)?;
    Ok(names
        .iter()
        .map(|name| JobFolder::of(all, name).path.join(GIVEN_TO_THE_JOB))
        .filter(|file| file.exists())
        .collect())
}

#[derive(Debug, Clone)]
pub(crate) struct JobFolder {
    path: PathBuf,
}

impl JobFolder {
    pub(crate) fn at(path: PathBuf) -> JobFolder {
        JobFolder { path }
    }

    pub(crate) fn of(all: &Path, name: &JobName) -> JobFolder {
        JobFolder::at(all.join(name.as_str()))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn all(&self) -> Result<&Path> {
        self.path
            .parent()
            .ok_or_else(|| Error::other(format!("{} is in no folder", self.path.display())))
    }

    pub(crate) fn make(&self, record: &Record) -> Result<()> {
        let all = self.all()?;
        create_for_owner_alone(all)?;
        let apart = tempfile::Builder::new()
            .prefix(BEING_WRITTEN)
            .tempdir_in(all)?;
        let new = JobFolder::at(apart.path().join(INSIDE));
        std::fs::create_dir(&new.path)?;
        new.write(record)?;
        std::fs::rename(&new.path, &self.path).map_err(|error| match error.kind() {
            ErrorKind::DirectoryNotEmpty => Error::from(ErrorKind::AlreadyExists),
            _ => error,
        })
    }

    pub(crate) fn read(&self) -> Result<Option<Record>> {
        let path = self.path.join(RECORD);
        let read = match std::fs::read(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            text => text.and_then(|text| Ok(serde_json::from_slice(&text)?)),
        };
        read.map(Some)
            .map_err(|error| Error::other(format!("cannot read {}: {error}", path.display())))
    }

    fn write(&self, record: &Record) -> Result<()> {
        let mut file = tempfile::Builder::new()
            .prefix(BEING_WRITTEN)
            .tempfile_in(&self.path)?;
        serde_json::to_writer(&mut file, record)?;
        file.persist(self.path.join(RECORD))?;
        Ok(())
    }

    pub(crate) fn keep_why_the_machine_may_sleep(&self, why: &str) {
        let kept = tempfile::Builder::new()
            .prefix(BEING_WRITTEN)
            .tempfile_in(&self.path)
            .and_then(|mut file| {
                file.write_all(why.as_bytes())?;
                file.persist(self.path.join(MAY_SLEEP))?;
                Ok(())
            });
        if let Err(error) = kept {
            self.note(&format!(
                "the machine may sleep under the job, which could not be kept for the log: {why}: {error}"
            ));
        }
    }

    pub(crate) fn take_why_the_machine_may_sleep(&self) -> Option<String> {
        let path = self.path.join(MAY_SLEEP);
        let why = std::fs::read(&path).ok()?;
        std::fs::remove_file(&path).ok()?;
        Some(String::from_utf8_lossy(&why).into_owned())
    }

    pub(crate) fn log_once_why_the_machine_may_sleep(&self) {
        if let Some(why) = self.take_why_the_machine_may_sleep() {
            let job = self.path.file_name().unwrap_or_default();
            log_job_does_not_keep_awake(&job.to_string_lossy(), &why);
        }
    }

    fn remove(&self) -> Result<()> {
        let apart = tempfile::Builder::new()
            .prefix(BEING_REMOVED)
            .tempdir_in(self.all()?)?;
        let removed = apart.path().join(INSIDE);
        match std::fs::rename(&self.path, &removed) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            renamed => renamed?,
        }
        let _ = remove_tree(&removed);
        Ok(())
    }

    pub(crate) fn step(
        &self,
        record: &mut Record,
        event: Event,
        change: impl FnOnce(&mut Record),
    ) -> Result<()> {
        let from = record.state;
        let to = machines::step(from, event).map_err(Error::other)?;
        let mut next = record.clone();
        next.state = to;
        change(&mut next);
        let kept = if to.is_final() {
            self.log_once_why_the_machine_may_sleep();
            self.remove()
        } else {
            self.write(&next)
        };
        let job = self.path.file_name().unwrap_or_default().to_string_lossy();
        match &kept {
            Ok(()) => {
                tracing::info!(name: "os.supervised_job", job = &*job, %from, %event, %to, "os.supervised_job");
            }
            Err(error) => {
                tracing::warn!(name: "os.supervised_job", job = &*job, %from, %event, %to, failed = %error, "os.supervised_job");
            }
        }
        if !to.is_final() {
            let how = kept.as_ref().err().map_or_else(String::new, |error| {
                format!(", which could not be recorded: {error}")
            });
            self.note(&format!("{from} --> {to}: {event}{how}"));
        }
        kept?;
        *record = next;
        Ok(())
    }

    pub(crate) fn path_for_the_job(&self) -> Result<PathBuf> {
        Ok(self.path.canonicalize()?.join(GIVEN_TO_THE_JOB))
    }

    pub(crate) fn make_a_temporary_folder(&self) -> Result<()> {
        std::fs::create_dir(self.path.join(TEMPORARY))
    }

    pub(crate) fn file_for_the_job(&self) -> Result<(PathBuf, File)> {
        let path = self.path_for_the_job()?;
        File::create(&path)?;
        let file = File::open(&path)?;
        Ok((path, file))
    }

    pub(crate) fn keep_reading(
        &self,
        record: &mut Record,
        asleep: Asleep,
        read: std::result::Result<JobMemory, String>,
    ) {
        let before = record.memory;
        record.memory = match &read {
            Ok(memory) => {
                let launched_at = record.command.map_or(memory.read_at, |command| command.at);
                Some(before.map_or_else(
                    || MemoryRead::first(memory, launched_at),
                    |before| before.and(memory),
                ))
            }
            Err(_) => before.map(MemoryRead::unread_now),
        };
        if let Err(why) = read
            && before.is_none_or(|before| before.now().is_some())
        {
            self.note(&format!(
                "its memory is not known, so no cap can hold: {why}"
            ));
        }
        record.asleep = Some(asleep);
        if let Err(error) = self.write(record) {
            self.note(&format!(
                "its memory and the time asleep could not be recorded: {error}"
            ));
        }
    }

    pub(crate) fn note(&self, line: &str) {
        if let Ok(mut log) = self.log() {
            let _ = writeln!(log, "{} {line}", call_ended());
        }
    }

    pub(crate) fn log(&self) -> Result<File> {
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.log_path())
    }

    pub(crate) fn log_path(&self) -> PathBuf {
        self.path.join(LOG)
    }

    pub(crate) fn ask_to_stop(&self) -> Result<()> {
        match File::create(self.path.join(STOP_ASKED)) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    pub(crate) fn is_asked_to_stop(&self) -> bool {
        self.path.join(STOP_ASKED).exists()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::ErrorKind;
    use std::time::Duration;

    use jiff::{SignedDuration, Timestamp};
    use machines::supervised_job::{Event, State};

    use super::{
        JobFolder, KEPT_AFTER_THE_END, Record, SeenRunning, alone_with_the_records,
        clear_what_is_over, names_in,
    };
    use crate::{End, How, JobName, ListedProcess, Ps, StartedProcess};

    const BOOT: &str = "made-up-boot";

    fn starting() -> Record {
        Record::of_a_starting_job(Duration::from_secs(1), String::from(BOOT), BTreeMap::new())
    }

    #[test]
    fn a_process_no_tick_is_read_of_is_known_by_the_start_ps_told_whatever_the_clock_says() {
        let dir = tempfile::tempdir().unwrap();
        let ps = dir.path().join("ps");
        let told = |start: &str| {
            let script = format!("#!/bin/sh\necho '7 1 7 10 S {start} made-up'\n");
            crate::write_program(&ps, script).unwrap();
            Ps::at(&ps)
        };
        let hour = SignedDuration::from_hours(1);
        let seen = SeenRunning::told_by(7, None, &told("Fri Dec 25 10:00:00 2026"));
        for at in [seen.at - hour * 100_000, seen.at, seen.at + hour * 100_000] {
            let seen = SeenRunning { at, ..seen };
            for (start, is_it) in [
                ("Fri Dec 25 10:00:00 2026", true),
                ("Fri Dec 25 09:10:00 2026", false),
                ("Fri Dec 25 11:10:00 2026", false),
            ] {
                let runs = seen.still_runs(&told(start)).unwrap();
                assert_eq!(runs, is_it, "{start}, seen at {at}");
            }
        }
    }

    #[test]
    fn a_name_is_taken_until_its_job_is_forgotten_and_only_whole_folders_are_listed() {
        let all = tempfile::tempdir().unwrap();
        let name = JobName::new("wf-1").unwrap();
        let folder = JobFolder::of(all.path(), &name);
        folder.make(&starting()).unwrap();
        let taken = folder.make(&starting()).unwrap_err();
        assert_eq!(taken.kind(), ErrorKind::AlreadyExists);
        assert_eq!(names_in(all.path()).unwrap(), [name]);

        let mut record = folder.read().unwrap().unwrap();
        for event in [Event::Run, Event::End, Event::Forget] {
            folder.step(&mut record, event, |_| {}).unwrap();
        }
        assert_eq!(folder.read().unwrap(), None);
        assert_eq!(std::fs::read_dir(all.path()).unwrap().count(), 0);
        folder.make(&starting()).unwrap();
    }

    #[test]
    fn a_record_changes_only_as_its_machine_allows() {
        let all = tempfile::tempdir().unwrap();
        let folder = JobFolder::at(all.path().join("wf-1"));
        let mut record = starting();
        folder.make(&record).unwrap();
        let refused = folder.step(&mut record, Event::End, |_| {}).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "supervised_job: cannot end while starting"
        );
        assert_eq!(record.state, State::Starting);
        assert_eq!(folder.read().unwrap(), Some(record));
    }

    #[test]
    fn a_record_that_cannot_be_read_is_an_error_and_never_an_absent_job() {
        let all = tempfile::tempdir().unwrap();
        let folder = JobFolder::at(all.path().join("wf-1"));
        folder.make(&starting()).unwrap();
        std::fs::write(folder.path().join(super::RECORD), "{\"state\":").unwrap();
        assert!(folder.read().is_err());
    }

    fn over(state: State, at: Timestamp) -> Record {
        let end = End {
            how: How::Exited { code: 0 },
            ended_at: Some(at),
            memory_peak: None,
            cpu_ns: None,
            timed_out: false,
            asleep: None,
        };
        Record {
            state,
            end: (state == State::Ended).then_some(end),
            lost_at: (state == State::Lost).then_some(at),
            ..starting()
        }
    }

    const SUPERVISOR: u32 = 70;
    const COMMAND: u32 = 71;
    const LEFT_BY_IT: u32 = 72;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    fn listed(pid: u32, group: u32, started: i64) -> ListedProcess {
        ListedProcess {
            process: StartedProcess {
                pid,
                started_at: at(started),
            },
            parent: 1,
            group: Some(group),
            ended: false,
            memory_bytes: 0,
            command: String::new(),
        }
    }

    fn running() -> Record {
        let seen = |pid| SeenRunning {
            pid,
            at: at(0),
            started: None,
        };
        Record {
            state: State::Running,
            kept_by: seen(SUPERVISOR),
            command: Some(seen(COMMAND)),
            ..starting()
        }
    }

    #[test]
    fn a_start_clears_what_is_over_for_a_week_or_of_an_earlier_boot_and_no_job_that_runs() {
        let dir = tempfile::tempdir().unwrap();
        let all = dir.path().join("supervised-jobs");
        let now: Timestamp = "2026-12-25T10:00:00Z".parse().unwrap();
        let a_week_ago = now - KEPT_AFTER_THE_END;
        let just_under = a_week_ago + SignedDuration::from_secs(1);
        let in_state = |state| Record {
            state,
            ..starting()
        };
        let earlier = |record| Record {
            boot: String::from("an-earlier-boot"),
            ..record
        };
        let mut runs_for_long = in_state(State::Running);
        runs_for_long.kept_by.at = a_week_ago - KEPT_AFTER_THE_END;
        for (name, record) in [
            ("keep-starting", starting()),
            ("keep-running", runs_for_long),
            ("keep-stopping", in_state(State::Stopping)),
            ("keep-past-its-limit", in_state(State::PastItsLimit)),
            (
                "keep-past-its-memory-cap",
                in_state(State::PastItsMemoryCap),
            ),
            ("keep-ended", over(State::Ended, just_under)),
            ("keep-lost", over(State::Lost, just_under)),
            ("clear-ended", over(State::Ended, a_week_ago)),
            ("clear-lost", over(State::Lost, a_week_ago)),
            ("clear-earlier-running", earlier(in_state(State::Running))),
            ("clear-earlier-ended", earlier(over(State::Ended, now))),
        ] {
            JobFolder::at(all.join(name)).make(&record).unwrap();
        }
        let cut = JobFolder::at(all.join("keep-cut-short"));
        cut.make(&starting()).unwrap();
        std::fs::write(cut.path().join(super::RECORD), "{\"state\":").unwrap();

        let alone = alone_with_the_records(&all).unwrap();
        clear_what_is_over(&all, &alone, BOOT, now).unwrap();
        let left = names_in(&all).unwrap();
        assert_eq!(left.len(), 8, "{left:?}");
        assert!(left.iter().all(|name| name.as_str().starts_with("keep-")));
    }

    #[test]
    fn a_job_has_processes_while_its_supervisor_or_anything_in_its_group_runs() {
        let supervisor = listed(SUPERVISOR, SUPERVISOR, 0);
        let command = listed(COMMAND, COMMAND, 0);
        let left = listed(LEFT_BY_IT, COMMAND, 50);
        let zombie = ListedProcess {
            ended: true,
            ..command.clone()
        };
        for state in [
            State::Running,
            State::Stopping,
            State::PastItsLimit,
            State::PastItsMemoryCap,
        ] {
            let record = Record { state, ..running() };
            for runs in [
                vec![supervisor.clone()],
                vec![command.clone()],
                vec![left.clone()],
                vec![zombie.clone(), left.clone()],
            ] {
                assert!(record.has_processes_in(&runs), "{state}: {runs:?}");
            }
            for gone in [vec![], vec![zombie.clone()], vec![listed(9, 9, 0)]] {
                assert!(!record.has_processes_in(&gone), "{state}: {gone:?}");
            }
        }
    }

    #[test]
    fn processes_that_got_the_pids_of_a_job_later_are_not_its_own() {
        let later = [
            listed(SUPERVISOR, SUPERVISOR, 60),
            listed(COMMAND, COMMAND, 60),
            listed(LEFT_BY_IT, COMMAND, 61),
        ];
        assert!(!running().has_processes_in(&later));
    }

    #[test]
    fn an_ended_job_has_only_what_outlives_its_end_in_its_group() {
        let ended = Record {
            state: State::Ended,
            end: Some(End {
                how: How::Exited { code: 0 },
                ended_at: Some(at(100)),
                memory_peak: None,
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            }),
            ..running()
        };
        assert!(!ended.has_processes_in(&[listed(SUPERVISOR, SUPERVISOR, 0)]));
        assert!(ended.has_processes_in(&[listed(LEFT_BY_IT, COMMAND, 50)]));
        assert!(!ended.has_processes_in(&[listed(LEFT_BY_IT, COMMAND, 105)]));
    }
}
