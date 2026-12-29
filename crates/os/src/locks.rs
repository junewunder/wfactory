use std::ffi::OsString;
use std::io::Error;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use serde::Serialize;

use crate::job_processes::{LSOF, LSOF_ANSWERS_WITHIN, LSOF_TELLS_PIDS_AND_NAMES, parse_lsof};
use crate::jobs_slice::JOBS_SLICE;
use crate::machine_folder::System;
use crate::name::JobName;
use crate::run::ask;

pub const PROC_LOCKS: &str = "/proc/locks";
pub(crate) const READINGS_OF_LOCKS: usize = 4;
pub(crate) const HOLDS_A_LOCK: &str = "lock:";
const BLOCKED_MARK: &str = "->";
const SERVICE_SUFFIX: &str = ".service";
const LSOF_FOUND_NONE: Option<i32> = Some(1);

const _: () = assert!(
    READINGS_OF_LOCKS > 1,
    "the kernel hands /proc/locks over a page at a time, so one reading can miss a process that holds a lock: keep READINGS_OF_LOCKS above 1"
);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FlockHolders {
    pub holding: Vec<u32>,
    pub waiting: Vec<u32>,
    pub holding_or_waiting: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Flock {
    pub(crate) pid: u32,
    pub(crate) inode: u64,
    pub(crate) blocked: bool,
}

impl Flock {
    fn parse(line: &str) -> Option<Flock> {
        let mut words = line.split_whitespace().skip(1).peekable();
        let blocked = words.next_if_eq(&BLOCKED_MARK).is_some();
        let words: Vec<&str> = words.collect();
        let ["FLOCK", _advisory, _mode, pid, id, ..] = words[..] else {
            return None;
        };
        Some(Flock {
            pid: pid.parse().ok()?,
            inode: id.rsplit(':').next()?.parse().ok()?,
            blocked,
        })
    }
}

pub(crate) fn flocks(locks: &str) -> impl Iterator<Item = Flock> + '_ {
    locks.lines().filter_map(Flock::parse)
}

pub fn parse_flock_holders(locks: &str, inode: u64) -> FlockHolders {
    let mut holders = FlockHolders::default();
    for flock in flocks(locks).filter(|flock| flock.inode == inode) {
        let into = if flock.blocked {
            &mut holders.waiting
        } else {
            &mut holders.holding
        };
        if !into.contains(&flock.pid) {
            into.push(flock.pid);
        }
    }
    holders
}

impl FlockHolders {
    fn and(mut self, other: FlockHolders) -> FlockHolders {
        for (into, from) in [
            (&mut self.holding, other.holding),
            (&mut self.waiting, other.waiting),
            (&mut self.holding_or_waiting, other.holding_or_waiting),
        ] {
            for pid in from {
                if !into.contains(&pid) {
                    into.push(pid);
                }
            }
        }
        self
    }

    pub fn with_recorded_holder(self, recorded: Option<u32>) -> FlockHolders {
        let (holding, waiting) = self
            .holding_or_waiting
            .into_iter()
            .partition(|pid| Some(*pid) == recorded);
        FlockHolders {
            holding: self.holding,
            waiting: self.waiting,
            holding_or_waiting: Vec::new(),
        }
        .and(FlockHolders {
            holding,
            waiting,
            holding_or_waiting: Vec::new(),
        })
    }
}

fn named_in_any_of(
    mut readings: impl Iterator<Item = std::io::Result<String>>,
    inode: u64,
) -> std::io::Result<FlockHolders> {
    readings.try_fold(FlockHolders::default(), |found, locks| {
        Ok(found.and(parse_flock_holders(&locks?, inode)))
    })
}

pub fn read_flock_holders(path: &Path) -> std::io::Result<FlockHolders> {
    if !path.try_exists()? {
        return Ok(FlockHolders::default());
    }
    match System::HERE {
        System::Linux => {
            let readings = std::iter::repeat_with(|| std::fs::read_to_string(PROC_LOCKS));
            flock_holders(path, readings.take(READINGS_OF_LOCKS))
        }
        System::MacOs => openers_told_by_lsof(Path::new(LSOF), path),
    }
}

fn openers_told_by_lsof(lsof: &Path, path: &Path) -> std::io::Result<FlockHolders> {
    let args: Vec<OsString> = LSOF_TELLS_PIDS_AND_NAMES
        .iter()
        .map(OsString::from)
        .chain([OsString::from("--"), path.into()])
        .collect();
    let ran = ask(lsof, &args, LSOF_ANSWERS_WITHIN).map_err(|error| Error::other(error.why()))?;
    let said = ran.stderr.trim();
    if !ran.succeeded() && !(ran.code == LSOF_FOUND_NONE && said.is_empty()) {
        return Err(Error::other(format!("{} failed: {said}", lsof.display())));
    }
    Ok(parse_flock_openers(&ran.stdout))
}

pub fn parse_flock_openers(told_by_lsof: &str) -> FlockHolders {
    let mut openers: Vec<u32> = parse_lsof(told_by_lsof)
        .into_iter()
        .map(|opened| opened.pid)
        .collect();
    openers.sort_unstable();
    openers.dedup();
    FlockHolders {
        holding_or_waiting: openers,
        ..FlockHolders::default()
    }
}

fn flock_holders(
    path: &Path,
    readings: impl Iterator<Item = std::io::Result<String>>,
) -> std::io::Result<FlockHolders> {
    let inode = std::fs::metadata(path)?.ino();
    let path = std::fs::canonicalize(path)?;
    let mut found = named_in_any_of(readings, inode).map_err(|error| {
        let why = format!("cannot read {PROC_LOCKS}: {error}");
        Error::new(error.kind(), why)
    })?;
    found.holding.retain(|pid| has_open(*pid, &path));
    found.waiting.retain(|pid| has_open(*pid, &path));
    if found.holding.is_empty() {
        found.holding = holding_by_their_open_files(&path, inode)?;
    }
    Ok(found)
}

fn holding_by_their_open_files(path: &Path, inode: u64) -> std::io::Result<Vec<u32>> {
    let mut holding: Vec<u32> = std::fs::read_dir("/proc")?
        .filter_map(|process| process.ok()?.file_name().to_str()?.parse().ok())
        .filter(|pid| {
            opened_as(*pid, path).any(|fd| {
                std::fs::read_to_string(Path::new(&format!("/proc/{pid}/fdinfo")).join(fd))
                    .is_ok_and(|told| tells_of_a_flock_taken_by(&told, *pid, inode))
            })
        })
        .collect();
    holding.sort_unstable();
    Ok(holding)
}

fn tells_of_a_flock_taken_by(fdinfo: &str, pid: u32, inode: u64) -> bool {
    fdinfo
        .lines()
        .filter_map(|line| Flock::parse(line.strip_prefix(HOLDS_A_LOCK)?))
        .any(|flock| (flock.pid, flock.inode) == (pid, inode))
}

fn opened_as(pid: u32, path: &Path) -> impl Iterator<Item = OsString> + '_ {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(move |fd| std::fs::read_link(fd.path()).is_ok_and(|target| target == path))
        .map(|fd| fd.file_name())
}

fn has_open(pid: u32, path: &Path) -> bool {
    opened_as(pid, path).next().is_some()
}

fn parse_service_of_cgroup(cgroup: &str) -> Option<JobName> {
    cgroup.lines().find_map(|line| {
        line.rsplit('/')
            .find_map(|part| part.strip_suffix(SERVICE_SUFFIX))
            .and_then(|name| JobName::new(name).ok())
    })
}

fn parse_job_of_cgroup(cgroup: &str) -> Option<JobName> {
    cgroup.lines().find_map(|line| {
        let parts: Vec<&str> = line.split('/').collect();
        parts.windows(2).rev().find_map(|pair| {
            let name = JobName::new(pair[1].strip_suffix(SERVICE_SUFFIX)?).ok()?;
            (pair[0] == JOBS_SLICE || name.is_as_a_store_names_its_jobs()).then_some(name)
        })
    })
}

fn read_cgroup(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()
}

pub fn read_service_of_process(pid: u32) -> Option<JobName> {
    parse_service_of_cgroup(&read_cgroup(pid)?)
}

pub(crate) fn read_job_of_process(pid: u32) -> Option<JobName> {
    parse_job_of_cgroup(&read_cgroup(pid)?)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::MetadataExt;

    use super::{
        FlockHolders, flock_holders, named_in_any_of, openers_told_by_lsof, parse_flock_holders,
        parse_flock_openers, parse_job_of_cgroup, parse_service_of_cgroup, read_flock_holders,
    };

    #[test]
    fn a_lock_file_that_is_missing_has_no_holder_and_a_missing_list_of_locks_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key.writing");
        assert_eq!(read_flock_holders(&path).unwrap(), FlockHolders::default());
        File::create(&path).unwrap();
        let missing = std::iter::once(Err(std::io::ErrorKind::NotFound.into()));
        let error = flock_holders(&path, missing).unwrap_err();
        assert!(
            error.to_string().starts_with("cannot read /proc/locks: "),
            "a reading that failed never means that nobody holds the lock: {error}"
        );
    }

    #[test]
    fn of_the_processes_lsof_lists_the_recorded_one_holds_the_lock_and_the_others_wait() {
        let openers = parse_flock_openers(
            "p5151\nf9\nn/s/key.writing\np4242\nf7\nn/s/key.writing\nf8\nn/s/key.writing\n",
        );
        assert_eq!(openers.holding_or_waiting, [4242, 5151]);
        assert_eq!(
            openers.clone().with_recorded_holder(Some(4242)),
            FlockHolders {
                holding: vec![4242],
                waiting: vec![5151],
                holding_or_waiting: Vec::new(),
            }
        );
        assert_eq!(
            openers.with_recorded_holder(Some(1)).waiting,
            [4242, 5151],
            "a recorded process that lsof does not list has let the lock go"
        );
    }

    #[test]
    fn an_lsof_that_lists_nobody_means_no_holder_and_one_that_fails_or_is_missing_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let (lsof, lock) = (dir.path().join("lsof"), dir.path().join("key.writing"));
        let missing = openers_told_by_lsof(&lsof, &lock).unwrap_err();
        assert!(missing.to_string().contains("lsof"), "{missing}");
        let told_by = |script: &str| {
            crate::write_program(&lsof, format!("#!/bin/sh\n{script}\n")).unwrap();
            openers_told_by_lsof(&lsof, &lock)
        };
        assert_eq!(told_by("exit 1").unwrap(), FlockHolders::default());
        assert_eq!(
            told_by("echo p42").unwrap(),
            FlockHolders::default(),
            "a process is counted by the file it has open"
        );
        assert_eq!(
            told_by("printf 'p42\\nf3\\nn/s/key.writing\\n'")
                .unwrap()
                .holding_or_waiting,
            [42]
        );
        for fails in ["echo 'no access' >&2; exit 1", "kill -9 $$"] {
            let error = told_by(fails).unwrap_err();
            assert!(error.to_string().contains("failed"), "{fails}: {error}");
        }
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "reads who holds a lock from /proc")]
    fn a_holder_the_kernel_skipped_in_every_reading_is_found_by_its_open_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.lock");
        let held = File::create(&path).unwrap();
        let _only_opened = File::open(&path).unwrap();
        let holding_when_every_reading_skips_it = || {
            let readings = (0..super::READINGS_OF_LOCKS).map(|_| Ok(String::new()));
            flock_holders(&path, readings).unwrap().holding
        };
        assert!(
            holding_when_every_reading_skips_it().is_empty(),
            "a process that only has the file open holds no lock"
        );
        held.lock().unwrap();
        assert_eq!(
            holding_when_every_reading_skips_it(),
            [std::process::id()],
            "locks taken and let go meanwhile can hide a holder from every reading of /proc/locks: ask the open files of the processes before saying that nobody holds it"
        );
        held.unlock().unwrap();
        assert!(holding_when_every_reading_skips_it().is_empty());
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "reads who holds a lock from /proc")]
    fn a_scoped_lander_is_found_when_every_reading_names_only_another_branch() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let release = dir.path().join("release");
        std::fs::create_dir(&main).unwrap();
        std::fs::create_dir(&release).unwrap();
        let elsewhere = File::create(release.join("link.lock")).unwrap();
        elsewhere.lock().unwrap();
        let zelda = File::create(main.join("zelda.lock")).unwrap();
        zelda.lock().unwrap();
        let _only_opened = File::create(main.join("link.lock")).unwrap();

        let pid = std::process::id();
        let inode = elsewhere.metadata().unwrap().ino();
        let only_release = format!("1: FLOCK ADVISORY WRITE {pid} fd:01:{inode} 0 EOF\n");
        let holding_on_main = |scope: &str| {
            let path = main.join(format!("{scope}.lock"));
            let readings = (0..super::READINGS_OF_LOCKS).map(|_| Ok(only_release.clone()));
            flock_holders(&path, readings).unwrap().holding
        };
        assert_eq!(
            holding_on_main("zelda"),
            [pid],
            "check the open files for the missing lock even when another lock names its holder"
        );
        assert!(
            holding_on_main("link").is_empty(),
            "a lock on another branch or scope must leave this scope waiting"
        );
    }

    #[test]
    fn a_holder_or_waiter_the_kernel_skipped_in_all_readings_but_one_is_still_named() {
        let named = "7: FLOCK  ADVISORY  READ  4242 fd:01:917 0 EOF
7: -> FLOCK  ADVISORY  WRITE 5151 fd:01:917 0 EOF
";
        let skipped = "6: FLOCK  ADVISORY  WRITE 8484 fd:01:918 0 EOF\n";
        for at in 0..3 {
            let readings =
                (0..3).map(|reading| Ok(String::from(if reading == at { named } else { skipped })));
            assert_eq!(
                named_in_any_of(readings, 917).unwrap(),
                FlockHolders {
                    holding: vec![4242],
                    waiting: vec![5151],
                    holding_or_waiting: Vec::new(),
                },
                "the kernel hands /proc/locks over a page at a time, so a lock let go between two pages hides another one, and never invents one: believe every reading that names a process"
            );
        }
    }

    #[test]
    fn a_flocks_holders_and_waiters_are_read_from_the_lines_naming_its_inode_on_any_device() {
        let locks = "1: FLOCK  ADVISORY  WRITE 4242 fd:01:917 0 EOF
1: -> FLOCK  ADVISORY  READ  5151 fd:01:917 0 EOF
1: -> FLOCK  ADVISORY  WRITE 6262 fd:01:917 0 EOF
2: POSIX  ADVISORY  WRITE 7373 fd:01:917 0 EOF
3: FLOCK  ADVISORY  WRITE 8484 fd:01:918 0 EOF
4: OFDLCK ADVISORY  READ  -1 fd:01:917 0 EOF
5: FLOCK  ADVISORY  WRITE 9595 00:26:917 0 EOF
6: FLOCK  ADVISORY  WRITE 1111 00:26:9170 0 EOF
";
        assert_eq!(
            parse_flock_holders(locks, 917),
            FlockHolders {
                holding: vec![4242, 9595],
                waiting: vec![5151, 6262],
                holding_or_waiting: Vec::new(),
            }
        );
    }

    const OF_THE_PERSON: &str = "0::/user.slice/user-1000.slice/user@1000.service";

    fn job_in(group: &str) -> Option<String> {
        parse_job_of_cgroup(&format!("{OF_THE_PERSON}/{group}\n")).map(String::from)
    }

    fn service_in(group: &str) -> Option<String> {
        parse_service_of_cgroup(&format!("{OF_THE_PERSON}/{group}\n")).map(String::from)
    }

    #[test]
    fn a_process_in_a_jobs_service_names_the_job_and_one_outside_names_none() {
        for (group, job) in [
            ("wf.slice/wf-0a1b2c3d-7.service", "wf-0a1b2c3d-7"),
            ("app.slice/wf-0a1b2c3d-7.service", "wf-0a1b2c3d-7"),
            ("wf.slice/wf-test-inside.service", "wf-test-inside"),
            ("wf.slice/wf-0a1b2c3d-7.service/tests", "wf-0a1b2c3d-7"),
            (
                "wf.slice/wf-0a1b2c3d-7.service/app.slice/sample-agent.service",
                "wf-0a1b2c3d-7",
            ),
        ] {
            assert_eq!(job_in(group).as_deref(), Some(job), "{group}");
        }
        for group in ["session.slice/term.scope", "app.slice/term.scope"] {
            assert_eq!(job_in(group), None, "{group}");
            assert_eq!(service_in(group), None, "{group}");
        }
    }

    #[test]
    fn a_service_the_job_runner_did_not_start_is_no_job_and_is_still_named_as_the_service() {
        for name in [
            "sample-agent",
            "wf-keeper-0a1b2c3d",
            "wf-at-0a1b2c3d-7",
            "wf-agent-7",
            "wf-0a1b2c3d",
        ] {
            let group = format!("app.slice/{name}.service");
            assert_eq!(
                job_in(&group),
                None,
                "no room was reserved for {group}, so what runs in it is in no job"
            );
            assert_eq!(service_in(&group).as_deref(), Some(name));
        }
    }
}
