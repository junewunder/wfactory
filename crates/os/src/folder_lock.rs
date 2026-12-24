use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::locks::{READINGS_OF_LOCKS, flocks};
use crate::{JobName, PROC_LOCKS, read_flock_holders, read_job_of_process};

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

pub fn read_held_folder(job: &JobName) -> Result<Option<HeldFolder>, String> {
    let readings = std::iter::repeat_with(|| std::fs::read_to_string(PROC_LOCKS));
    let blocked = blocked_in_any_of(readings.take(READINGS_OF_LOCKS))
        .map_err(|error| format!("cannot read {PROC_LOCKS}: {error}"))?;
    for blocked in blocked {
        if read_job_of_process(blocked.pid).as_ref() != Some(job) {
            continue;
        }
        let Some(lock) = cargo_lock_opened_by(&blocked) else {
            continue;
        };
        let holders = read_flock_holders(&lock)
            .map_err(|error| format!("cannot read who holds {}: {error}", lock.display()))?;
        let holders = holders.holding.into_iter().map(|pid| FolderHolder {
            pid,
            job: read_job_of_process(pid),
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
    use std::path::Path;

    use super::{FolderHolder, blocked_in_any_of, held_by_others, is_cargos_lock};
    use crate::JobName;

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
