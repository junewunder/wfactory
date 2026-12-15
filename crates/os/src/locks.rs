use std::os::unix::fs::MetadataExt;
use std::path::Path;

use serde::Serialize;

use crate::name::JobName;

pub const PROC_LOCKS: &str = "/proc/locks";
const BLOCKED_MARK: &str = "->";
const SERVICE_SUFFIX: &str = ".service";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FlockHolders {
    pub holding: Vec<u32>,
    pub waiting: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileId {
    pub major: u64,
    pub minor: u64,
    pub inode: u64,
}

impl FileId {
    pub fn of(path: &Path) -> std::io::Result<FileId> {
        let meta = std::fs::metadata(path)?;
        let dev = meta.dev();
        Ok(FileId {
            major: ((dev >> 32) & 0xffff_f000) | ((dev >> 8) & 0x0000_0fff),
            minor: ((dev >> 12) & 0xffff_ff00) | (dev & 0x0000_00ff),
            inode: meta.ino(),
        })
    }

    fn named_by(self, field: &str) -> bool {
        let mut parts = field.split(':');
        let (Some(major), Some(minor), Some(inode), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        u64::from_str_radix(major, 16) == Ok(self.major)
            && u64::from_str_radix(minor, 16) == Ok(self.minor)
            && inode.parse::<u64>() == Ok(self.inode)
    }
}

pub fn parse_flock_holders(locks: &str, file: FileId) -> FlockHolders {
    let mut holders = FlockHolders::default();
    for line in locks.lines() {
        let mut words = line.split_whitespace().skip(1).peekable();
        let blocked = words.next_if_eq(&BLOCKED_MARK).is_some();
        let words: Vec<&str> = words.collect();
        let [kind, _advisory, _mode, pid, id, ..] = words[..] else {
            continue;
        };
        if kind != "FLOCK" || !file.named_by(id) {
            continue;
        }
        let Ok(pid) = pid.parse::<u32>() else {
            continue;
        };
        let into = if blocked {
            &mut holders.waiting
        } else {
            &mut holders.holding
        };
        if !into.contains(&pid) {
            into.push(pid);
        }
    }
    holders
}

pub fn read_flock_holders(path: &Path) -> std::io::Result<FlockHolders> {
    let file = FileId::of(path)?;
    Ok(parse_flock_holders(
        &std::fs::read_to_string(PROC_LOCKS)?,
        file,
    ))
}

pub fn parse_job_of_cgroup(cgroup: &str) -> Option<JobName> {
    cgroup.lines().find_map(|line| {
        line.rsplit('/')
            .find_map(|part| part.strip_suffix(SERVICE_SUFFIX))
            .and_then(|name| JobName::new(name).ok())
    })
}

pub fn read_job_of_process(pid: u32) -> Option<JobName> {
    parse_job_of_cgroup(&std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?)
}

#[cfg(test)]
mod tests {
    use super::{FileId, FlockHolders, parse_flock_holders, parse_job_of_cgroup};

    #[test]
    fn a_flocks_holders_and_waiters_are_read_from_the_lines_naming_its_device_and_inode() {
        let locks = "1: FLOCK  ADVISORY  WRITE 4242 fd:01:917 0 EOF
1: -> FLOCK  ADVISORY  READ  5151 fd:01:917 0 EOF
1: -> FLOCK  ADVISORY  WRITE 6262 fd:01:917 0 EOF
2: POSIX  ADVISORY  WRITE 7373 fd:01:917 0 EOF
3: FLOCK  ADVISORY  WRITE 8484 fd:01:918 0 EOF
4: OFDLCK ADVISORY  READ  -1 fd:01:917 0 EOF
5: FLOCK  ADVISORY  WRITE 9595 08:02:917 0 EOF
";
        let file = FileId {
            major: 0xfd,
            minor: 1,
            inode: 917,
        };
        assert_eq!(
            parse_flock_holders(locks, file),
            FlockHolders {
                holding: vec![4242],
                waiting: vec![5151, 6262],
            }
        );
    }

    #[test]
    fn a_process_in_a_jobs_service_names_the_job_and_one_outside_names_none() {
        assert_eq!(
            parse_job_of_cgroup(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/wf-0a1b2c3d-7.service\n"
            )
            .map(|name| name.to_string()),
            Some(String::from("wf-0a1b2c3d-7"))
        );
        assert_eq!(
            parse_job_of_cgroup(
                "0::/user.slice/user-1000.slice/user@1000.service/session.slice/term.scope\n"
            ),
            None
        );
    }
}
