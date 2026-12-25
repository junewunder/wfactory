use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Result, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use machines::Machine;
use machines::supervised_job::{Event, State};
use serde::{Deserialize, Serialize};

use crate::job_memory::{JobMemory, MemoryRead};
use crate::machine_folder::create_for_owner_alone;
use crate::run::call_ended;
use crate::{End, JobName, ListedProcess, Processes, ProcessesUnread};

const FOLDER: &str = "supervised-jobs";
const RECORD: &str = "record.json";
const LOG: &str = "supervisor.log";
const STOP_ASKED: &str = "stop";
const BEING_WRITTEN: &str = ".new-";
const BEING_REMOVED: &str = ".gone-";
const INSIDE: &str = "job";
const GIVEN_TO_THE_JOB: &str = "given-to-the-job";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SeenRunning {
    pub(crate) pid: u32,
    at: Timestamp,
}

impl SeenRunning {
    pub(crate) fn now(pid: u32) -> SeenRunning {
        SeenRunning {
            pid,
            at: call_ended(),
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

    fn is(&self, listed: &ListedProcess) -> bool {
        listed.process.pid == self.pid && listed.has_run_since(self.at)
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
pub(crate) struct Record {
    #[serde(with = "in_a_word")]
    pub(crate) state: State,
    pub(crate) kept_by: SeenRunning,
    pub(crate) command: Option<SeenRunning>,
    pub(crate) stop_timeout: Duration,
    pub(crate) promise: BTreeMap<String, String>,
    pub(crate) memory: Option<MemoryRead>,
    pub(crate) end: Option<End>,
}

impl Record {
    pub(crate) fn of_a_starting_job(
        stop_timeout: Duration,
        promise: BTreeMap<String, String>,
    ) -> Record {
        Record {
            state: State::INITIAL,
            kept_by: SeenRunning::this_process(),
            command: None,
            stop_timeout,
            promise,
            memory: None,
            end: None,
        }
    }

    pub(crate) fn has_processes_in(&self, listed: &[ListedProcess]) -> bool {
        let ended_at = self.end.as_ref().and_then(|end| end.ended_at);
        self.is_kept_by_one_of(listed)
            || self
                .command
                .is_some_and(|command| command.left_in_its_group(ended_at, listed))
    }

    pub(crate) fn is_kept_by_one_of(&self, listed: &[ListedProcess]) -> bool {
        self.state != State::Ended && listed.iter().any(|one| self.kept_by.is(one))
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

    fn all(&self) -> Result<&Path> {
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

    fn remove(&self) -> Result<()> {
        let apart = tempfile::Builder::new()
            .prefix(BEING_REMOVED)
            .tempdir_in(self.all()?)?;
        match std::fs::rename(&self.path, apart.path().join(INSIDE)) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            renamed => renamed,
        }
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

    pub(crate) fn file_for_the_job(&self) -> Result<(PathBuf, File)> {
        let path = self.path.canonicalize()?.join(GIVEN_TO_THE_JOB);
        File::create(&path)?;
        let file = File::open(&path)?;
        Ok((path, file))
    }

    pub(crate) fn keep_memory(
        &self,
        record: &mut Record,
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
        if record.memory != before
            && let Err(error) = self.write(record)
        {
            self.note(&format!("its memory could not be recorded: {error}"));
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

    use jiff::Timestamp;
    use machines::supervised_job::{Event, State};

    use super::{JobFolder, Record, SeenRunning, names_in};
    use crate::{End, How, JobName, ListedProcess, StartedProcess};

    fn starting() -> Record {
        Record::of_a_starting_job(Duration::from_secs(1), BTreeMap::new())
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
        let seen = |pid| SeenRunning { pid, at: at(0) };
        Record {
            state: State::Running,
            kept_by: seen(SUPERVISOR),
            command: Some(seen(COMMAND)),
            ..starting()
        }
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
            }),
            ..running()
        };
        assert!(!ended.has_processes_in(&[listed(SUPERVISOR, SUPERVISOR, 0)]));
        assert!(ended.has_processes_in(&[listed(LEFT_BY_IT, COMMAND, 50)]));
        assert!(!ended.has_processes_in(&[listed(LEFT_BY_IT, COMMAND, 105)]));
    }
}
