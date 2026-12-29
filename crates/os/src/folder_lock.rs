use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::locks::{HOLDS_A_LOCK, READINGS_OF_LOCKS, flocks, read_service_of_process};
use crate::{JobName, PROC_LOCKS, read_flock_holders};

pub const CARGO_LOCKS: [&str; 3] = [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderHolder {
    pub pid: u32,
    pub job: Option<JobName>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldFolder {
    pub folder: PathBuf,
    pub holder: Option<FolderHolder>,
}

struct Blocked {
    pid: u32,
    inode: u64,
}

fn blocked_in_any_of(
    readings: impl Iterator<Item = std::io::Result<String>>,
) -> std::io::Result<Vec<Blocked>> {
    let mut blocked: Vec<Blocked> = Vec::new();
    for locks in readings {
        for flock in flocks(&locks?).filter(|flock| flock.blocked) {
            if !blocked
                .iter()
                .any(|seen| (seen.pid, seen.inode) == (flock.pid, flock.inode))
            {
                blocked.push(Blocked {
                    pid: flock.pid,
                    inode: flock.inode,
                });
            }
        }
    }
    Ok(blocked)
}

fn is_cargos_lock(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| CARGO_LOCKS.iter().any(|lock| name == *lock))
}

fn cargo_lock_opened_by(blocked: &Blocked) -> Option<PathBuf> {
    std::fs::read_dir(format!("/proc/{}/fd", blocked.pid))
        .ok()?
        .filter_map(|fd| std::fs::read_link(fd.ok()?.path()).ok())
        .filter(|path| is_cargos_lock(path))
        .find(|path| std::fs::metadata(path).is_ok_and(|lock| lock.ino() == blocked.inode))
}

fn held_by_others(
    job: &JobName,
    holders: impl IntoIterator<Item = FolderHolder>,
) -> Option<Option<FolderHolder>> {
    let mut held = false;
    for holder in holders {
        held = true;
        if holder.job.as_ref() != Some(job) {
            return Some(Some(holder));
        }
    }
    (!held).then_some(None)
}

fn has_a_cargo_lock_open_that_it_does_not_hold(pid: u32) -> bool {
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    fds.filter_map(Result::ok).any(|fd| {
        std::fs::read_link(fd.path()).is_ok_and(|path| is_cargos_lock(&path))
            && std::fs::read_to_string(
                Path::new(&format!("/proc/{pid}/fdinfo")).join(fd.file_name()),
            )
            .is_ok_and(|told| !told.lines().any(|line| line.starts_with(HOLDS_A_LOCK)))
    })
}

pub(crate) fn read_held_folder(
    job: &JobName,
    processes: Option<&[u32]>,
    job_of: &dyn Fn(u32) -> Option<JobName>,
) -> Result<Option<HeldFolder>, String> {
    held_folder(job, processes, job_of, || {
        std::fs::read_to_string(PROC_LOCKS)
    })
}

fn held_folder(
    job: &JobName,
    processes: Option<&[u32]>,
    job_of: &dyn Fn(u32) -> Option<JobName>,
    read_every_lock_of_the_machine: impl FnMut() -> std::io::Result<String>,
) -> Result<Option<HeldFolder>, String> {
    if processes.is_some_and(|pids| {
        !pids
            .iter()
            .any(|pid| has_a_cargo_lock_open_that_it_does_not_hold(*pid))
    }) {
        return Ok(None);
    }
    let readings = std::iter::repeat_with(read_every_lock_of_the_machine);
    let blocked = blocked_in_any_of(readings.take(READINGS_OF_LOCKS))
        .map_err(|error| format!("cannot read {PROC_LOCKS}: {error}"))?;
    for blocked in blocked {
        if read_service_of_process(blocked.pid).as_ref() != Some(job) {
            continue;
        }
        let Some(lock) = cargo_lock_opened_by(&blocked) else {
            continue;
        };
        let holders = read_flock_holders(&lock)
            .map_err(|error| format!("cannot read who holds {}: {error}", lock.display()))?;
        let holders = holders.holding.into_iter().map(|pid| FolderHolder {
            pid,
            job: read_service_of_process(pid)
                .filter(|service| service == job)
                .or_else(|| job_of(pid)),
        });
        if let Some(holder) = held_by_others(job, holders) {
            return Ok(Some(HeldFolder {
                folder: lock.parent().unwrap_or(&lock).to_path_buf(),
                holder,
            }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::path::Path;

    use super::{FolderHolder, blocked_in_any_of, held_by_others, held_folder, is_cargos_lock};
    use crate::JobName;
    use crate::locks::READINGS_OF_LOCKS;

    #[test]
    fn a_blocked_process_is_found_once_though_only_some_readings_name_it() {
        let named = "1: FLOCK  ADVISORY  WRITE 42 fd:01:917 0 EOF
1: -> FLOCK  ADVISORY  WRITE 51 fd:01:917 0 EOF
";
        let readings = ["", named, named].map(|locks| Ok(String::from(locks)));
        let found: Vec<(u32, u64)> = blocked_in_any_of(readings.into_iter())
            .unwrap()
            .iter()
            .map(|blocked| (blocked.pid, blocked.inode))
            .collect();
        assert_eq!(found, [(51, 917)]);
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "reads who holds a lock from /proc")]
    fn the_locks_of_the_machine_are_read_only_for_a_job_that_may_wait_for_a_build_folder() {
        const LOOKS: usize = 50;
        let job = JobName::new("wf-a-1").unwrap();
        let folder = tempfile::tempdir().unwrap();
        let lock = folder.path().join(super::CARGO_LOCKS[0]);
        let readings_in = |looks: usize, processes: Option<&[u32]>| {
            let mut readings = 0;
            for _ in 0..looks {
                let seen = held_folder(&job, processes, &|_| None, || {
                    readings += 1;
                    Ok(String::new())
                });
                assert_eq!(seen, Ok(None));
            }
            readings
        };
        let own: Option<&[u32]> = Some(&[std::process::id()]);
        let why = "every reading of /proc/locks holds up whoever takes a file lock on the machine";
        assert_eq!(readings_in(LOOKS, own), 0, "no build: {why}");
        let holds = File::create(&lock).unwrap();
        holds.lock().unwrap();
        assert_eq!(readings_in(LOOKS, own), 0, "it holds the folder: {why}");
        let _waits = File::open(&lock).unwrap();
        assert_eq!(readings_in(1, own), READINGS_OF_LOCKS, "it may wait");
        assert_eq!(
            readings_in(1, None),
            READINGS_OF_LOCKS,
            "processes that cannot be listed may wait"
        );
    }

    #[test]
    fn only_the_locks_of_a_build_folder_count_and_not_that_of_the_package_cache() {
        for lock in super::CARGO_LOCKS {
            assert!(is_cargos_lock(&Path::new("/w/target/debug").join(lock)));
        }
        for other in ["/home/.cargo/.package-cache", "/w/Cargo.lock"] {
            assert!(!is_cargos_lock(Path::new(other)), "{other}");
        }
    }

    #[test]
    fn a_job_whose_own_process_holds_the_folder_works_and_does_not_wait() {
        let job = |name: &str| JobName::new(name).unwrap();
        let holder = |pid, name: Option<&str>| FolderHolder {
            pid,
            job: name.map(job),
        };
        let me = job("wf-a-1");
        assert_eq!(held_by_others(&me, [holder(5, Some("wf-a-1"))]), None);
        for other in [holder(6, Some("wf-a-2")), holder(7, None)] {
            assert_eq!(held_by_others(&me, [other.clone()]), Some(Some(other)));
        }
        assert_eq!(
            held_by_others(&me, []),
            Some(None),
            "a holder that ended or let go this moment is not named, and the job still waits"
        );
    }
}
